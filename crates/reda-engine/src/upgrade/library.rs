//! Bringing an editable Library, some of its elements or a file by itself up to the current
//! format.
//!
//! A Library is read in any supported format and each of its files keeps its own, so an
//! element can be upgraded by itself, with the elements of the same Library it is made of.
//! Saving one that is of an older format, or needs one, is refused with the plan for just
//! those ([`check_save`]); the edit stays in its editor until the files are upgraded.
//!
//! The new files are first made in `.reda/upgrade/<plan>/` of the Library ([`Stage`]), so an
//! upgrade of a large one that was stopped goes on where it was. Then the originals are
//! copied to a verified backup, and all files change as one
//! ([`transaction`](crate::store::transaction)).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use reda_command::{CommandError, Session, Timestamp};
use reda_library::{ElementKind, LIBRARY_EXTENSION, LibraryIndex, LibraryRoot, Origin, scan};
use reda_model::{Footprint, LibraryElement, LibraryInfo, Uuid};
use reda_package::sha256_hex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::backup::{self, Backup, Originals, Owner, OwnerKind, Reason};
use super::{APPROVAL_REQUIRED, UpgradedFile, format_of};
use crate::format::library::{
    read_footprint, read_library_info, read_part, read_symbol, write_element, write_library_info,
};
use crate::format::{
    FORMAT, FileKind, LoadError, read_board_template, read_fab_file, read_rules_file,
    write_fab_file, write_rules_file,
};
use crate::library::{DiskLibraryFiles, registered_roots, scan_registered};
use crate::models::{self, Wanted};
use crate::resolve::files;
use crate::store::transaction::{self, Change, Disk};

/// The first REDA that opens format 5 files.
const MINIMUM_REDA: &str = "0.4.5";
/// Where the new files are made, in the Library.
const STAGING: &str = ".reda/upgrade";

/// Which files to upgrade.
#[derive(Clone, Debug, Default)]
pub struct LibraryAsk {
    /// A registered Library. This or `path`.
    pub library: Option<Uuid>,
    /// The folder of a Library or its `.redalib` file, or a file by itself.
    pub path: Option<PathBuf>,
    /// Only these elements and what they are made of.
    pub elements: Vec<Uuid>,
    /// Only elements of these kinds and what they are made of.
    pub kinds: Vec<ElementKind>,
    pub backup_root: Option<PathBuf>,
}

impl LibraryAsk {
    /// Whether it names a Library or a file at all: otherwise the open Project is meant.
    pub fn is_given(&self) -> bool {
        self.library.is_some()
            || self.path.is_some()
            || !self.elements.is_empty()
            || !self.kinds.is_empty()
    }
}

/// What upgrading files of a Library, or a file by itself, does.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct LibraryPlan {
    /// The Library; left out for a file by itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library: Option<Uuid>,
    /// The Library's name or the file's.
    pub name: String,
    /// The Library's folder, or the file.
    pub path: PathBuf,
    /// The format the files get.
    pub to_format: u32,
    /// The files that change, each with the format it has.
    pub files: Vec<PlannedElement>,
    /// Every file of the Library that is of an older format is among `files`.
    pub whole: bool,
    /// How many files of the Library are of an older format and stay so.
    pub left: usize,
    /// The first REDA release that reads the files afterwards. An older one still reads the
    /// files that stay as they are.
    pub minimum_reda: String,
    /// Models the Footprints among `files` place and the Library hasn't got. Their
    /// placements are kept.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_models: Vec<String>,
    /// What to look at, though none of it is lost.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// The folder the backup goes under; left out when none is known: then `backup_root`
    /// must name one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_root: Option<PathBuf>,
    /// Names this plan: `migration.apply` takes it back. Another plan has another.
    pub preview_hash: String,
}

/// A file of a Library that an upgrade changes.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct PlannedElement {
    /// Relative to the Library's folder, or the name of a file by itself.
    pub path: String,
    pub from_format: u32,
    pub sha256: String,
    /// The element in it; left out for the Library's own file and a file by itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element: Option<Uuid>,
    /// An element among `files` that is made of this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needed_by: Option<String>,
}

/// Hears how far a long upgrade is, and can stop it.
pub(crate) type Tick<'a> = &'a mut dyn FnMut(usize, usize, &str) -> Result<(), CommandError>;

/// What is to be upgraded, as the session has it. The rest of the work doesn't need the
/// session.
pub(crate) struct Target {
    /// The folder the files' paths start from.
    folder: PathBuf,
    kind: OwnerKind,
    uuid: Uuid,
    name: String,
    path: PathBuf,
    /// The Library's own file.
    header: Option<String>,
    /// The files to upgrade if they are of an older format, with the element and why.
    files: BTreeMap<String, Chosen>,
    /// Every element file of the Library.
    all: Vec<String>,
    /// Whether all of it was asked for.
    whole: bool,
    index: LibraryIndex,
    backup_root: Option<PathBuf>,
}

#[derive(Clone, Debug, Default)]
struct Chosen {
    element: Option<Uuid>,
    needed_by: Option<String>,
}

fn at(path: &Path, e: &std::io::Error) -> CommandError {
    CommandError::internal(format!("reading {}: {e}", path.display()))
}

/// The format of the file at `path`, from its start alone when REDA wrote it.
fn format_at(path: &Path) -> Result<Option<u32>, CommandError> {
    let mut start = Vec::new();
    let file = std::fs::File::open(path).map_err(|e| at(path, &e))?;
    (file.take(64).read_to_end(&mut start)).map_err(|e| at(path, &e))?;
    match format_of(&start) {
        Some(format) => Ok(Some(format)),
        None => Ok(format_of(&std::fs::read(path).map_err(|e| at(path, &e))?)),
    }
}

/// The element files directly in the folders of the Library at `root`.
fn element_files(root: &Path) -> Result<Vec<String>, CommandError> {
    let mut files = Vec::new();
    for kind in ElementKind::ALL {
        let folder = root.join(kind.folder());
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(at(&folder, &e)),
        };
        for entry in entries {
            let entry = entry.map_err(|e| at(&folder, &e))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let ours = Path::new(&name)
                .extension()
                .is_some_and(|e| e == kind.extension());
            if ours && entry.file_type().is_ok_and(|t| t.is_file()) {
                files.push(format!("{}/{name}", kind.folder()));
            }
        }
    }
    files.sort();
    Ok(files)
}

/// The Library's own file in the folder `root`, when it is a Library's.
fn header_of(root: &Path) -> Option<String> {
    let mut found = (std::fs::read_dir(root).ok()?.flatten())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| (Path::new(n).extension()).is_some_and(|e| e == LIBRARY_EXTENSION));
    let header = found.next()?;
    found.next().is_none().then_some(header)
}

/// The folder of the Library that has the element file `path`.
fn library_with(path: &Path) -> Option<PathBuf> {
    let folder = path.parent()?;
    let name = folder.file_name()?.to_str()?;
    let kind = ElementKind::ALL.into_iter().find(|k| k.folder() == name)?;
    let root = folder.parent()?;
    let ours = path.extension().is_some_and(|e| e == kind.extension());
    (ours && header_of(root).is_some()).then(|| root.to_owned())
}

fn same_place(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Finds what `ask` names. Reads the Libraries' files, and changes nothing.
pub(crate) fn target(session: &Session, ask: &LibraryAsk) -> Result<Target, CommandError> {
    let backup_root = super::backup_root(session, ask.backup_root.as_deref());
    let roots = registered_roots(session);
    let mut elements = ask.elements.clone();
    let (root, origin, index) = match (&ask.library, &ask.path) {
        (Some(uuid), None) => {
            let index = scan_registered(session);
            let library = index.library(*uuid).ok_or_else(|| {
                CommandError::not_found(format!("no registered Library has UUID {uuid}"))
            })?;
            (library.root.clone(), library.origin, index)
        }
        (None, Some(path)) => {
            let path = std::path::absolute(path).unwrap_or_else(|_| path.clone());
            if !path.exists() {
                return Err(CommandError::not_found(format!(
                    "{} does not exist",
                    path.display()
                )));
            }
            let inside = library_with(&path);
            let root = match &inside {
                Some(root) => root.clone(),
                None if path.is_dir() => path.clone(),
                None if FileKind::of(&path) == Some(FileKind::Library) => {
                    path.parent().unwrap_or(Path::new("")).to_owned()
                }
                None if !ask.elements.is_empty() || !ask.kinds.is_empty() => {
                    return Err(CommandError::invalid_params(
                        "/path",
                        format!("{} is not a Library", path.display()),
                    ));
                }
                None => return alone(&path, backup_root),
            };
            let origin = (roots.iter())
                .find(|r| same_place(&r.path, &root))
                .map_or(Origin::User, |r| r.origin);
            let only = LibraryRoot::new(&root, origin);
            let index = scan(&[only], &mut DiskLibraryFiles);
            if inside.is_some() {
                let found = (index.libraries().next()).and_then(|l| {
                    (all_elements(l)).find(|u| index.file_of(*u).is_some_and(|f| f == path))
                });
                let Some(uuid) = found else {
                    return Err(unreadable(&path, &index));
                };
                elements.push(uuid);
            }
            (root, origin, index)
        }
        _ => {
            return Err(CommandError::invalid_params(
                "",
                "give either a registered `library` or a `path`",
            ));
        }
    };
    if let Some(why) = origin.read_only() {
        return Err(CommandError::rejected(format!(
            "{why}; it comes with REDA in the current format"
        )));
    }
    let Some(header) = header_of(&root) else {
        return Err(CommandError::rejected(format!(
            "{} is not a Library: it needs exactly one .{LIBRARY_EXTENSION} file",
            root.display()
        )));
    };
    let library = (index.libraries())
        .find(|l| same_place(&l.root, &root))
        .ok_or_else(|| unreadable(&root.join(&header), &index))?;
    let (uuid, name) = (library.info.uuid, library.info.name.clone());
    let whole = elements.is_empty() && ask.kinds.is_empty();
    let all = element_files(&root)?;
    let mut files: BTreeMap<String, Chosen> = BTreeMap::new();
    if whole {
        files.insert(header.clone(), Chosen::default());
        files.extend(all.iter().map(|f| (f.clone(), Chosen::default())));
    } else {
        for element in &elements {
            if let Some(why) = library
                .family_parts
                .get(element)
                .map(|_| "a family makes it from its table, which has a format of its own")
            {
                return Err(CommandError::rejected(format!(
                    "{element} has no file to upgrade: {why}"
                )));
            }
            if !all_elements(library).any(|u| u == *element) {
                return Err(CommandError::not_found(format!(
                    "Library {name} has no element {element} that can be read"
                )));
            }
        }
        let of_kind = all_elements(library).filter(|u| {
            !library.family_parts.contains_key(u)
                && (index.element(*u)).is_some_and(|e| ask.kinds.contains(&ElementKind::of(&e)))
        });
        let chosen: BTreeSet<Uuid> = elements.iter().copied().chain(of_kind).collect();
        for uuid in &chosen {
            let Some(element) = element_in(library, *uuid) else {
                continue;
            };
            let mut add = |uuid: Uuid, needed_by: Option<String>| {
                let path = index.file_of(uuid).and_then(|f| f.strip_prefix(&root).ok());
                if let Some(path) = path
                    && element_in(library, uuid).is_some()
                {
                    let file = files.entry(slashed(path)).or_default();
                    file.needed_by = file.needed_by.take().or(needed_by);
                }
            };
            add(*uuid, None);
            for uuid in made_of(&element) {
                add(uuid, Some(element.name().to_owned()));
            }
        }
    }
    let by_file: BTreeMap<String, Uuid> = all_elements(library)
        .filter_map(|u| {
            let path = index.file_of(u)?.strip_prefix(&root).ok()?;
            Some((slashed(path), u))
        })
        .collect();
    for (path, chosen) in &mut files {
        chosen.element = by_file.get(path).copied();
    }
    Ok(Target {
        folder: root.clone(),
        kind: OwnerKind::Library,
        uuid,
        name,
        path: root,
        header: Some(header),
        files,
        all,
        whole,
        index,
        backup_root,
    })
}

/// `path` with `/` between its parts, as a manifest and a plan name it.
fn slashed(path: &Path) -> String {
    let parts: Vec<_> = path.iter().map(|p| p.to_string_lossy()).collect();
    parts.join("/")
}

/// The refusal for a file the Library can't be read with, in the scan's words.
fn unreadable(path: &Path, index: &LibraryIndex) -> CommandError {
    let problems = index.problems();
    let why = (problems.iter())
        .find(|p| p.path == path)
        .map_or("it could not be read", |p| p.message.as_str());
    CommandError::rejected(format!("{}: {why}", path.display()))
}

/// The UUIDs of what a Library holds.
fn all_elements(library: &reda_library::Library) -> impl Iterator<Item = Uuid> + '_ {
    (library.symbols.keys())
        .chain(library.footprints.keys())
        .chain(library.parts.keys())
        .chain(library.board_templates.keys())
        .copied()
}

fn element_in(library: &reda_library::Library, uuid: Uuid) -> Option<LibraryElement> {
    let symbol = |u| library.symbols.get(&u).cloned().map(LibraryElement::Symbol);
    let footprint = |u| (library.footprints.get(&u).cloned()).map(LibraryElement::Footprint);
    let part = |u| library.parts.get(&u).cloned().map(LibraryElement::Part);
    let template = |u| {
        (library.board_templates.get(&u).cloned())
            .map(|t| LibraryElement::BoardTemplate(Box::new(t)))
    };
    (symbol(uuid).or_else(|| footprint(uuid)))
        .or_else(|| part(uuid))
        .or_else(|| template(uuid))
}

/// The elements `element` is made of. A Board Template has its own copies.
fn made_of(element: &LibraryElement) -> Vec<Uuid> {
    match element {
        LibraryElement::Part(part) => {
            (part.symbol.iter().chain(&part.footprints).copied()).collect()
        }
        _ => Vec::new(),
    }
}

/// The Footprints in `element`, which place Models.
fn footprints(element: &LibraryElement) -> Vec<&Footprint> {
    match element {
        LibraryElement::Footprint(footprint) => vec![footprint],
        LibraryElement::BoardTemplate(template) => {
            (template.footprint_copies.iter().map(|c| &c.footprint)).collect()
        }
        _ => Vec::new(),
    }
}

/// A file that is in no Library.
fn alone(path: &Path, backup_root: Option<PathBuf>) -> Result<Target, CommandError> {
    let kind = FileKind::of(path);
    if matches!(
        kind,
        None | Some(FileKind::Project | FileKind::Sheet | FileKind::Pcb)
    ) {
        let why = match kind {
            None if path.extension().is_some_and(|e| e == "redacollection") => {
                "is a released collection, which is never rewritten: REDA reads it as it is"
            }
            None => "is no file REDA upgrades",
            Some(_) => "belongs to a Project: open that, and save it",
        };
        return Err(CommandError::invalid_params(
            "/path",
            format!("{} {why}", path.display()),
        ));
    }
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let place = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    Ok(Target {
        folder: path.parent().unwrap_or(Path::new("")).to_owned(),
        kind: OwnerKind::File,
        uuid: Uuid::NIL.named(&format!("reda/upgrade/{}", place.display())),
        name: name.clone(),
        path: path.to_owned(),
        header: None,
        files: BTreeMap::from([(name.clone(), Chosen::default())]),
        all: vec![name],
        whole: true,
        index: LibraryIndex::default(),
        backup_root,
    })
}

/// A file in the current format, and the element in it when it is one of a Library.
struct Converted {
    bytes: Vec<u8>,
    element: Option<LibraryElement>,
}

/// The file `bytes` of `kind` in the current format, once that is proved to hold the same.
fn convert(kind: FileKind, path: &Path, bytes: &[u8]) -> Result<Converted, String> {
    fn proved<T: PartialEq>(
        path: &Path,
        bytes: &[u8],
        read: impl Fn(&Path, &[u8]) -> Result<T, LoadError>,
        write: impl Fn(&T) -> Result<Vec<u8>, crate::canonical::CanonicalError>,
    ) -> Result<(Vec<u8>, T), String> {
        let is = read(path, bytes).map_err(|e| e.to_string())?;
        let new = write(&is).map_err(|e| e.to_string())?;
        let again = read(path, &new).map_err(|e| e.to_string())?;
        match again == is {
            true => Ok((new, is)),
            false => Err(format!("{} would not read back as it is", path.display())),
        }
    }
    let other = |bytes| Converted {
        bytes,
        element: None,
    };
    match kind {
        FileKind::Symbol | FileKind::Footprint | FileKind::Part | FileKind::BoardTemplate => {
            let read = |path: &Path, bytes: &[u8]| {
                let element = element_of(kind, path, bytes)?;
                Ok(element.expect("an element's kind"))
            };
            let (bytes, element) = proved(path, bytes, read, write_element)?;
            Ok(Converted {
                bytes,
                element: Some(element),
            })
        }
        FileKind::Library => {
            let (bytes, _): (_, LibraryInfo) =
                proved(path, bytes, read_library_info, write_library_info)?;
            Ok(other(bytes))
        }
        FileKind::FabPreset => {
            (proved(path, bytes, read_fab_file, write_fab_file)).map(|(bytes, _)| other(bytes))
        }
        FileKind::Rules => {
            (proved(path, bytes, read_rules_file, write_rules_file)).map(|(bytes, _)| other(bytes))
        }
        FileKind::Project | FileKind::Sheet | FileKind::Pcb => {
            Err(format!("{} belongs to a Project", path.display()))
        }
    }
}

/// The element in the file `bytes`, when `kind` is an element's.
fn element_of(
    kind: FileKind,
    path: &Path,
    bytes: &[u8],
) -> Result<Option<LibraryElement>, LoadError> {
    let element = match kind {
        FileKind::Symbol => LibraryElement::Symbol(read_symbol(path, bytes)?),
        FileKind::Footprint => LibraryElement::Footprint(read_footprint(path, bytes)?),
        FileKind::Part => LibraryElement::Part(read_part(path, bytes)?),
        FileKind::BoardTemplate => {
            LibraryElement::BoardTemplate(Box::new(read_board_template(path, bytes)?))
        }
        _ => return Ok(None),
    };
    Ok(Some(element))
}

/// The new files of an upgrade as far as they are made, kept on disk so that it can go on
/// after it was stopped.
struct Stage {
    folder: PathBuf,
    /// What each file held and holds in its new form, for those that are made.
    made: BTreeMap<String, StagedFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StagedFile {
    path: String,
    from: String,
    to: String,
}

impl Stage {
    const LIST: &'static str = "made.jsonl";

    /// The stage of the plan called `plan` in the Library at `root`, with what is in it.
    fn open(root: &Path, plan: &str) -> Result<Stage, CommandError> {
        let below = format!("{STAGING}/{}", &plan[..plan.len().min(32)]);
        let folder = files::below(root, &below)
            .map_err(|why| CommandError::rejected(format!("{why}. Nothing was changed")))?;
        let failed = |e: std::io::Error| {
            CommandError::internal(format!(
                "writing {}: {e}. Nothing was changed",
                folder.display()
            ))
        };
        crate::fs::state_folder(root).map_err(failed)?;
        std::fs::create_dir_all(&folder).map_err(failed)?;
        let list = std::fs::read_to_string(folder.join(Stage::LIST)).unwrap_or_default();
        // The last line may be cut short.
        let made = (list.lines())
            .filter_map(|line| serde_json::from_str::<StagedFile>(line).ok())
            .map(|file| (file.path.clone(), file))
            .collect();
        Ok(Stage { folder, made })
    }

    /// The new form of the file `path`, when it was made from the bytes with the digest
    /// `from` and is whole.
    fn get(&self, path: &str, from: &str) -> Option<Vec<u8>> {
        let made = self.made.get(path).filter(|made| made.from == from)?;
        let bytes = std::fs::read(self.folder.join(&made.to)).ok()?;
        (sha256_hex(&bytes) == made.to).then_some(bytes)
    }

    fn put(&mut self, path: &str, from: &str, bytes: &[u8]) -> Result<(), CommandError> {
        let made = StagedFile {
            path: path.to_owned(),
            from: from.to_owned(),
            to: sha256_hex(bytes),
        };
        let write = || {
            std::fs::write(self.folder.join(&made.to), bytes)?;
            let mut line = serde_json::to_string(&made)?;
            line.push('\n');
            let mut list = (std::fs::OpenOptions::new().append(true).create(true))
                .open(self.folder.join(Stage::LIST))?;
            list.write_all(line.as_bytes())
        };
        write().map_err(|e: std::io::Error| {
            // Most likely a full disk, where what it holds is in the way.
            let _ = std::fs::remove_dir_all(&self.folder);
            CommandError::internal(format!(
                "writing {}: {e}. Nothing was changed",
                self.folder.display()
            ))
        })?;
        self.made.insert(made.path.clone(), made);
        Ok(())
    }
}

/// Removes what [`Stage`]s left in the Library at `root`.
fn clear_stages(root: &Path) {
    if let Ok(folder) = files::below(root, STAGING) {
        let _ = std::fs::remove_dir_all(folder);
    }
}

/// What an upgrade would do, and the new files by their paths.
type Work = (LibraryPlan, BTreeMap<String, Vec<u8>>);

impl Target {
    /// The plan for it with the new files, or `None` when none of them is of an older
    /// format. New files that `stage` has are taken from there, and the others kept in it.
    fn work(
        &self,
        mut stage: Option<&mut Stage>,
        tick: Tick<'_>,
    ) -> Result<Option<Work>, CommandError> {
        let mut old = Vec::new();
        for path in self.files.keys() {
            let format = format_at(&self.folder.join(path))?;
            // One without a format can't be read, and says so below.
            if format.is_none_or(|format| format < FORMAT) {
                old.push(path);
            }
        }
        if old.is_empty() {
            return Ok(None);
        }
        let mut files = Vec::new();
        let mut new = BTreeMap::new();
        let mut warnings = Vec::new();
        let mut wanted: Vec<LibraryElement> = Vec::new();
        let mut unreadable = 0;
        for (i, path) in old.iter().enumerate() {
            tick(i, old.len(), path)?;
            let file = self.folder.join(path);
            let bytes = std::fs::read(&file).map_err(|e| at(&file, &e))?;
            let sha256 = sha256_hex(&bytes);
            let kind = FileKind::of(&file).expect("every file is of a kind");
            let staged = stage.as_ref().and_then(|s| s.get(path, &sha256));
            let mut fresh = false;
            let converted = match staged {
                Some(bytes) => (element_of(kind, &file, &bytes))
                    .map(|element| Converted { bytes, element })
                    .map_err(|e| e.to_string()),
                None => {
                    fresh = true;
                    convert(kind, &file, &bytes)
                }
            };
            let converted = match converted {
                Ok(converted) => converted,
                // In a whole Library one broken file, which is of no use now either, keeps
                // none of the others back.
                Err(why) if self.whole && self.kind == OwnerKind::Library => {
                    if Some(*path) == self.header.as_ref() {
                        return Err(CommandError::rejected(why));
                    }
                    unreadable += 1;
                    warnings.push(format!("{why}. It stays as it is"));
                    continue;
                }
                Err(why) => return Err(CommandError::rejected(why)),
            };
            if let Some(stage) = stage.as_mut().filter(|_| fresh) {
                stage.put(path, &sha256, &converted.bytes)?;
            }
            let chosen = &self.files[*path];
            files.push(PlannedElement {
                path: (*path).clone(),
                from_format: format_of(&bytes).unwrap_or(1),
                sha256,
                element: chosen.element,
                needed_by: chosen.needed_by.clone(),
            });
            new.insert((*path).clone(), converted.bytes);
            wanted.extend(converted.element.filter(|e| !footprints(e).is_empty()));
        }
        if unreadable > 0
            && let Some(header) = &self.header
        {
            // The Library's own file tells of the new format once all of it has it.
            files.retain(|f| f.path != *header);
            new.remove(header);
        }
        if files.is_empty() {
            return Ok(None);
        }
        let mut left = 0;
        for path in (self.all.iter().chain(&self.header)).filter(|p| !new.contains_key(*p)) {
            let format = format_at(&self.folder.join(path)).ok().flatten();
            left += usize::from(format.is_some_and(|format| format < FORMAT));
        }
        let mut missing_models = Vec::new();
        if self.kind == OwnerKind::Library {
            missing_models = self.models(&wanted).1;
            warnings.extend(missing_models.iter().map(|hash| {
                format!("the Model {hash} is missing from the Library. Its placements are kept")
            }));
        }
        let mut plan = LibraryPlan {
            library: (self.kind == OwnerKind::Library).then_some(self.uuid),
            name: self.name.clone(),
            path: self.path.clone(),
            to_format: FORMAT,
            whole: left == 0,
            files,
            left,
            minimum_reda: MINIMUM_REDA.into(),
            missing_models,
            warnings,
            backup_root: self.backup_root.clone(),
            preview_hash: String::new(),
        };
        let text = serde_json::to_vec(&plan).map_err(|e| CommandError::internal(e.to_string()))?;
        plan.preview_hash = sha256_hex(&text);
        Ok(Some((plan, new)))
    }

    /// The files of the Models that `elements` place which the Library has, and the hashes of
    /// those it hasn't.
    fn models(&self, elements: &[LibraryElement]) -> (Vec<String>, Vec<String>) {
        let find = |hash: &str| models::read_file(&self.folder, hash);
        let looks = (elements.iter().flat_map(crate::library::looking))
            .filter_map(|part| part.appearance.as_ref());
        let wanted =
            Wanted::of(elements.iter().flat_map(footprints), &find).with_looks(looks, &find);
        let (mut there, mut missing) = (Vec::new(), Vec::new());
        for (hash, file) in wanted.files() {
            match self.folder.join(&file).is_file() {
                true => there.push(file),
                false => missing.push(hash.to_owned()),
            }
        }
        (there, missing)
    }

    pub fn plan(&self, tick: Tick<'_>) -> Result<Option<LibraryPlan>, CommandError> {
        Ok(self.work(None, tick)?.map(|(plan, _)| plan))
    }

    /// Carries out the plan, which must still be the one `approved` names.
    pub fn apply(
        &self,
        approved: &str,
        now: Timestamp,
        tick: Tick<'_>,
    ) -> Result<LibraryUpgraded, CommandError> {
        let is_library = self.kind == OwnerKind::Library;
        // Settles an upgrade of this Library that was stopped, before its files are read.
        if is_library && transaction::settle(&self.folder, None)?.is_some() {
            return Err(CommandError::conflict(
                "an earlier change of this Library was interrupted and has been settled now; \
                 preview the upgrade again",
            ));
        }
        let mut stage = match is_library {
            true => Some(Stage::open(&self.folder, approved)?),
            false => None,
        };
        let work = self.work(stage.as_mut(), &mut |i, n, path| tick(i, 2 * n, path));
        let (plan, new) = match work {
            Ok(Some(work)) => work,
            Ok(None) => {
                clear_stages(&self.folder);
                return Err(CommandError::rejected(format!(
                    "every file asked for is of format {FORMAT} already"
                )));
            }
            Err(e) => return Err(e),
        };
        if plan.preview_hash != approved {
            if is_library {
                clear_stages(&self.folder);
            }
            let mut error = CommandError::conflict(
                "the files or what was asked for changed since the preview, so nothing was \
                 written. Look at the new plan",
            );
            error.details = Some(json!({"reason": "migration.plan_changed", "plan": plan}));
            return Err(error);
        }
        let root = plan
            .backup_root
            .as_deref()
            .ok_or_else(|| super::backup_root_required("name one in `backup_root`"))?;
        let originals = self.originals(&plan)?;
        let count = originals.files.len().max(1);
        let half = plan.files.len();
        let mut done = 0;
        let backup = backup::make(
            root,
            &originals,
            &|files| self.open(files, &originals),
            now,
            &mut || {
                let result = tick(half + half * done / count, 2 * half, "backup");
                done += 1;
                result
            },
        )?;
        let expected = |path: &str| {
            let file = self.folder.join(path);
            let bytes = std::fs::read(&file).map_err(|e| at(&file, &e))?;
            Ok::<_, CommandError>(sha256_hex(&bytes))
        };
        for file in &plan.files {
            if expected(&file.path)? != file.sha256 {
                return Err(CommandError::conflict(format!(
                    "{} changed during the upgrade, so nothing was changed",
                    file.path
                )));
            }
        }
        let files = (plan.files.iter())
            .map(|file| UpgradedFile {
                path: file.path.clone(),
                from_format: Some(file.from_format),
                to_format: FORMAT,
                before: Some(file.sha256.clone()),
                after: sha256_hex(&new[&file.path]),
            })
            .collect();
        if is_library {
            let changes = (new.into_iter())
                .map(|(path, bytes)| Change {
                    path,
                    new: Some(bytes),
                })
                .collect();
            let check = |read: &dyn Fn(&str) -> std::io::Result<Vec<u8>>| {
                for file in &plan.files {
                    let bytes = read(&file.path).map_err(|e| e.to_string())?;
                    let path = Path::new(&file.path);
                    let kind = FileKind::of(path).expect("every file is of a kind");
                    convert(kind, path, &bytes)?;
                }
                Ok(())
            };
            transaction::commit(
                &self.folder,
                changes,
                &[],
                None,
                &check,
                &mut Disk::default(),
            )?;
            clear_stages(&self.folder);
        } else {
            for (path, bytes) in new {
                let file = self.folder.join(path);
                crate::fs::write_atomic(&file, &bytes).map_err(|e| {
                    CommandError::internal(format!(
                        "writing {}: {e}. The file is as it was",
                        file.display()
                    ))
                })?;
            }
        }
        Ok(LibraryUpgraded {
            files,
            backup,
            plan,
        })
    }

    /// What is copied before the files of `plan` are replaced: all of the Library when all
    /// of it is upgraded, else the files that change with what they need to open.
    fn originals<'a>(&'a self, plan: &'a LibraryPlan) -> Result<Originals<'a>, CommandError> {
        let mut files: BTreeSet<String> = plan.files.iter().map(|f| f.path.clone()).collect();
        if self.whole && self.kind == OwnerKind::Library {
            backup::list_library(&self.folder, "", &mut files)?;
        } else {
            files.extend(self.header.clone());
            let elements: Vec<LibraryElement> = (plan.files.iter())
                .filter_map(|f| self.index.element(f.element?))
                .collect();
            files.extend(self.models(&elements).0);
        }
        Ok(Originals {
            owner: Owner {
                kind: self.kind,
                uuid: self.uuid,
                name: self.name.clone(),
                path: self.path.clone(),
            },
            folder: &self.folder,
            files,
            planned: (plan.files.iter())
                .map(|f| (f.path.as_str(), f.sha256.as_str()))
                .collect(),
            opens: self.header.clone().unwrap_or_else(|| self.name.clone()),
            partial: !self.whole,
            reason: Reason::Upgrade,
            from_formats: plan.files.iter().map(|f| f.from_format).collect(),
            to_format: FORMAT,
            plan: json!(plan),
        })
    }

    /// Reads what a backup in `files` is of from there alone.
    fn open(&self, files: &Path, of: &Originals<'_>) -> Result<(), String> {
        for path in of.planned.keys().copied().chain([of.opens.as_str()]) {
            let file = files.join(path);
            let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            let kind = FileKind::of(&file).expect("every file is of a kind");
            convert(kind, &file, &bytes)?;
        }
        Ok(())
    }
}

/// What an upgrade of a Library or a file by itself did.
pub(crate) struct LibraryUpgraded {
    pub files: Vec<UpgradedFile>,
    pub backup: Backup,
    pub plan: LibraryPlan,
}

/// The refusal of a write that needs a yes to `plan` first, with the params that ask
/// `migration.apply` for just that.
fn approval_required(plan: &LibraryPlan, what: &str, ask: &Value) -> CommandError {
    let names: Vec<&str> = plan.files.iter().map(|f| f.path.as_str()).collect();
    let names = match names.as_slice() {
        [a, b, c, rest @ ..] if !rest.is_empty() => {
            format!("{a}, {b}, {c} and {} more", rest.len())
        }
        names => names.join(", "),
    };
    let mut error = CommandError::rejected(format!(
        "{what} needs {names} in format {FORMAT}, which no REDA before {} opens. Nothing was \
         written. Run migration.preview with `ask` of the details to see what changes, then \
         migration.apply with its preview_hash and approval, and save again",
        plan.minimum_reda,
    ));
    error.details = Some(json!({"reason": APPROVAL_REQUIRED, "plan": plan, "ask": ask}));
    error
}

/// Refuses saving `elements` to the Library `library` of `index` while a file one of them
/// is saved to, or an element of the same Library it is made of, is of an older format.
pub(crate) fn check_save(
    session: &Session,
    index: &LibraryIndex,
    library: Uuid,
    elements: &[&LibraryElement],
) -> Result<(), CommandError> {
    let mut old = BTreeSet::new();
    for element in elements {
        for uuid in std::iter::once(element.uuid()).chain(made_of(element)) {
            let ours = index
                .library_of(uuid)
                .is_some_and(|l| l.info.uuid == library && !l.family_parts.contains_key(&uuid));
            if let Some(file) = index.file_of(uuid).filter(|_| ours)
                && format_at(file)?.is_some_and(|format| format < FORMAT)
            {
                old.insert(uuid);
            }
        }
    }
    if old.is_empty() {
        return Ok(());
    }
    let ask = json!({"library": library, "elements": old});
    let target = target(
        session,
        &LibraryAsk {
            library: Some(library),
            elements: old.into_iter().collect(),
            ..LibraryAsk::default()
        },
    )?;
    match target.plan(&mut |_, _, _| Ok(()))? {
        Some(plan) => {
            let names: Vec<&str> = elements.iter().map(|e| e.name()).collect();
            let what = format!("saving {}", names.join(", "));
            Err(approval_required(&plan, &what, &ask))
        }
        None => Ok(()),
    }
}

/// Refuses replacing the file `path`, which is in no Library, while it is of an older
/// format. One that isn't there can be written.
pub(crate) fn check_replace(session: &Session, path: &Path) -> Result<(), CommandError> {
    if !path.exists() || format_at(path)?.is_none_or(|format| format >= FORMAT) {
        return Ok(());
    }
    let ask = LibraryAsk {
        path: Some(path.to_owned()),
        ..LibraryAsk::default()
    };
    match target(session, &ask)?.plan(&mut |_, _, _| Ok(()))? {
        Some(plan) => {
            let what = format!("saving {}", plan.name);
            Err(approval_required(&plan, &what, &json!({"path": path})))
        }
        None => Ok(()),
    }
}
