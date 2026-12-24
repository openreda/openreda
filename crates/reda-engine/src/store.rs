//! Project open and save: mapping a Project folder to and from a [`Project`]. A save changes
//! all its files or none ([`transaction`]).

pub mod transaction;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use reda_command::{CommandError, Trash};
use reda_model::{
    DocumentEntry, DocumentKind, Footprint, ModelHash, Object, Project, ProjectProps, Scope, Uuid,
};

use crate::builders::add_document;
use crate::canonical::CanonicalError;
use crate::format::{
    FileKind, LoadError, Needed, ProjectFile, parse, read_bytes, read_pcb_file, read_sheet_file,
    write_pcb_file, write_project_file, write_project_file_with, write_sheet_file,
};
use crate::models::Wanted;
use schemars::JsonSchema;
use serde::Serialize;
use transaction::{Change, Disk, Lock, Recovered};

/// The extension of the Project file.
pub const PROJECT_EXTENSION: &str = "reda";

/// The Project file inside `folder` for a Project called `name`.
pub fn project_file_path(folder: &Path, name: &str) -> PathBuf {
    folder.join(format!("{name}.{PROJECT_EXTENSION}"))
}

/// The Project file a user-given path names: the path itself, or for a folder,
/// `<folder>/<folder name>.reda`. Nothing is found by scanning the folder.
pub fn resolve_project_file(path: &Path) -> PathBuf {
    if path.is_dir()
        && let Some(name) = path.file_name().and_then(|n| n.to_str())
    {
        return project_file_path(path, name);
    }
    path.to_owned()
}

/// A Project read from disk.
#[derive(Debug)]
pub struct Opened {
    pub project: Project,
    /// The Project folder.
    pub folder: PathBuf,
    /// Documents the Project file lists whose files are missing. They are left out of
    /// `project` and kept in its [`ProjectProps::missing`], so saving keeps listing them
    /// in the Project file and writes no file for them.
    pub missing: Vec<DocumentEntry>,
}

/// Reads the Project whose Project file is `project_file`. Returns it with its folder.
pub fn load(project_file: &Path) -> Result<(Project, PathBuf), LoadError> {
    load_from(project_file, read_bytes)
}

/// [`load`] with the file reading supplied by the caller, so tests and the fuzz target can
/// load a Project held in memory. `read` gets each file's path under the Project folder.
pub fn load_from(
    project_file: &Path,
    read: impl FnMut(&Path) -> Result<Vec<u8>, LoadError>,
) -> Result<(Project, PathBuf), LoadError> {
    open_from(project_file, read).map(|o| (o.project, o.folder))
}

/// Like [`load`], and reports the Documents whose files are missing.
pub fn open(project_file: &Path) -> Result<Opened, LoadError> {
    open_from(project_file, read_bytes)
}

/// [`open`], first settling a save of the Project that was stopped, and keeping others from
/// saving it while it is read. `trash` takes the files that save was still to trash.
pub fn open_settled(
    project_file: &Path,
    trash: Option<&dyn Trash>,
) -> Result<(Opened, Option<Recovered>), CommandError> {
    let folder = project_file.parent().unwrap_or(Path::new(""));
    let lock = Lock::to_read(folder)?;
    let recovered = transaction::settle_with(folder, trash, &lock)?;
    Ok((open(project_file)?, recovered))
}

/// [`open`] with the file reading supplied by the caller, as for [`load_from`].
pub fn open_from(
    project_file: &Path,
    mut read: impl FnMut(&Path) -> Result<Vec<u8>, LoadError>,
) -> Result<Opened, LoadError> {
    let invalid = |why: String| LoadError::Invalid(project_file.to_owned(), why);
    let name = project_file
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|_| {
            project_file
                .extension()
                .is_some_and(|e| e == PROJECT_EXTENSION)
        })
        .ok_or_else(|| invalid("is not a .reda Project file".into()))?;
    let folder = project_file
        .parent()
        .map(Path::to_owned)
        .unwrap_or_default();
    let file: ProjectFile = parse(FileKind::Project, project_file, &read(project_file)?)?;

    let mut project = Project::new(ProjectProps {
        uuid: file.project.uuid,
        name: name.to_owned(),
        documents: vec![],
        libraries: file.libraries.clone(),
        properties: file.properties.clone(),
        erc: file.erc,
        schematic: file.schematic,
        reannotate: file.reannotate,
        library_update: file.library_update,
        missing: vec![],
    });
    reda_model::text::check_object(&Object::Project(project.props().clone())).map_err(invalid)?;
    let mut missing = vec![];
    let mut tx = project.transaction();
    let mut order = vec![];
    for row in &file.documents {
        let entry = row.entry().map_err(invalid)?;
        let path = folder.join(entry.file_name());
        order.push(entry.uuid);
        let bytes = match read(&path) {
            Ok(bytes) => bytes,
            Err(LoadError::Missing(_)) => {
                missing.push(entry);
                continue;
            }
            Err(e) => return Err(e),
        };
        let objects = match entry.kind {
            DocumentKind::Schematic => read_sheet_file(&path, &bytes, entry.uuid)?,
            DocumentKind::Pcb => read_pcb_file(&path, &bytes, entry.uuid)?,
        };
        add_document(&mut tx, entry).map_err(|e| invalid(e.to_string()))?;
        for object in objects {
            tx.insert(object).map_err(|e| invalid(e.to_string()))?;
        }
    }
    let settings = (file.fab_presets.into_iter().map(Object::FabPreset))
        .chain(file.output_jobs.into_iter().map(Object::OutputJob));
    for object in settings {
        tx.insert(object).map_err(|e| invalid(e.to_string()))?;
    }
    if !missing.is_empty() {
        let mut props = tx.project().props().clone();
        props.missing = missing.clone();
        props.documents = order;
        tx.replace(Object::Project(props))
            .map_err(|e| invalid(e.to_string()))?;
    }
    tx.commit().map_err(|e| invalid(e.to_string()))?;
    Ok(Opened {
        project,
        folder,
        missing,
    })
}

/// Every file of the Project as canonical bytes, keyed by its `/`-separated path relative to
/// the Project folder, in write order: the Project file comes last.
pub fn encode(project: &Project) -> Result<Vec<(String, Vec<u8>)>, CanonicalError> {
    encode_scoped(project, None, &DocumentEntry::file_name)
}

/// The file `scope` names as [`encode`] writes it; `None` for a scope with no file in the
/// Project's folder.
pub(crate) fn encode_scope(project: &Project, scope: Scope) -> Option<Vec<u8>> {
    let files = encode_scoped(project, Some(scope), &DocumentEntry::file_name).ok()?;
    Some(files.into_iter().next_back()?.1)
}

/// Like [`encode`], but with `only` = `Some(scope)` just the one file `scope` names (the
/// Project file comes with `.reda/.gitignore`). `file_name` names each Document's file.
fn encode_scoped(
    project: &Project,
    only: Option<Scope>,
    file_name: &dyn Fn(&DocumentEntry) -> String,
) -> Result<Vec<(String, Vec<u8>)>, CanonicalError> {
    let wanted = |scope: Scope| only.is_none_or(|only| only == scope);
    let mut files: Vec<(String, Vec<u8>)> = vec![];
    if wanted(Scope::Project) {
        files.push((".reda/.gitignore".into(), b"*\n".to_vec()));
    }
    for entry in project
        .documents()
        .filter(|d| wanted(Scope::Document(d.uuid)))
    {
        let bytes = match entry.kind {
            DocumentKind::Schematic => {
                let sheet = project
                    .schematic_sheet(entry.uuid)
                    .expect("every Schematic entry has a sheet body");
                write_sheet_file(sheet)?
            }
            DocumentKind::Pcb => {
                let pcb = project
                    .pcb_document(entry.uuid)
                    .expect("every PCB entry has a PCB body");
                write_pcb_file(pcb)?
            }
        };
        files.push((file_name(entry), bytes));
    }
    if wanted(Scope::Project) {
        let name = format!("{}.{PROJECT_EXTENSION}", project.props().name);
        files.push((name, write_project_file(project)?));
    }
    Ok(files)
}

/// Writes the Project's files into `folder`, all of them or none: every file with `only` =
/// `None`, or just the one `only` names (the Project file comes with `.reda/.gitignore`).
/// Returns the written paths relative to `folder`. For a Project with no files on disk yet;
/// [`save_tracked`] also renames and trashes the files of renamed and deleted Documents.
pub fn save(
    folder: &Path,
    project: &Project,
    only: Option<Scope>,
) -> Result<Vec<String>, CommandError> {
    let mut on_disk = BTreeMap::new();
    let with = SaveWith::default();
    save_tracked(folder, project, only, &mut on_disk, with).map(|saved| saved.written)
}

/// What [`save_tracked`] did on disk. Paths are relative to the Project folder.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct Saved {
    /// Every file written, Models first and the Project file last. One that already held
    /// the same is among them. A Document saved alone comes with the Project file when what
    /// a reader needs changed, which that file says.
    pub written: Vec<String>,
    /// Files of renamed Documents moved to their new names; left out when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub renamed: Vec<RenamedFile>,
    /// Files of deleted Documents sent to the trash; left out when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub trashed: Vec<String>,
    /// Files of deleted Documents that could not be sent to the trash and stay in the
    /// folder, no longer part of the Project; left out when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_trashed: Vec<String>,
    /// Models in `models/` that no Document places any more, deleted; left out when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub deleted: Vec<String>,
    /// Models the saved Documents place, and records of how their Parts look, that are
    /// nowhere to be found or damaged, by hash. Their
    /// placements are saved as they are; left out when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_models: Vec<String>,
}

/// A file renamed on save, relative to the Project folder.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RenamedFile {
    pub from: String,
    pub to: String,
}

/// Where a save gets the Models the Project's `models/` lacks, and keeps those it deletes.
pub struct ModelTexts<'a> {
    pub text: &'a dyn Fn(&str) -> Option<std::sync::Arc<[u8]>>,
    pub kept: &'a reda_command::Models,
}

/// What a save takes besides the Project and where it goes.
#[derive(Default)]
pub struct SaveWith<'a> {
    /// Takes the files of deleted Documents; without one they stay.
    pub trash: Option<&'a dyn Trash>,
    pub models: Option<ModelTexts<'a>>,
    /// The save is refused unless each file named here still has that SHA-256.
    pub expected: Option<&'a BTreeMap<String, String>>,
    /// The files with edits that this save leaves unsaved. On disk they stay as they are.
    pub unsaved: Vec<Scope>,
    /// The Project with those edits, where the one saved is without them: the Models they
    /// place stay in the folder.
    pub working: Option<&'a Project>,
}

/// Like [`save`], keeping the Documents' files in step with the Project. `on_disk` holds
/// each Document's file as REDA last read or wrote it, and is updated to match.
///
/// Saving the Project file (`only` = `None` or the Project) also moves the files of renamed
/// Documents and sends those of deleted ones to `trash` (left on disk without one). Saving
/// a Document alone writes it to the file the Project file on disk lists, and trashes a
/// deleted Document's file it takes the place of.
///
/// The Project file's `compatibility` always tells of the files as this save leaves them, so
/// it is written too when a Document saved alone changes it, and nothing else in it is.
///
/// With `models`, the Project's `models/` is kept in step too (bodies.md#models-on-disk):
/// each Model the saved Documents' Footprint copies place is written when the folder lacks
/// it, and a whole-Project save deletes every Model no Document places. A Document saved
/// alone deletes nothing, because the others' files on disk may still place what it no
/// longer does; nor does a Project with missing Documents, whose Models are not known.
///
/// Recovery Snapshots of the edits that stay unsaved go on belonging to the files this save
/// rewrites under them.
///
/// All of it happens or none ([`transaction`]). On an error `on_disk` is as it was.
pub fn save_tracked(
    folder: &Path,
    project: &Project,
    only: Option<Scope>,
    on_disk: &mut BTreeMap<Uuid, String>,
    with: SaveWith<'_>,
) -> Result<Saved, CommandError> {
    let SaveWith {
        trash,
        models,
        expected,
        unsaved,
        working,
    } = with;
    let io = |path: &Path, e: std::io::Error| {
        CommandError::internal(format!("writing {}: {e}", path.display()))
    };
    let with_project = only.is_none_or(|only| only == Scope::Project);
    // Each Document's file as this save writes it.
    let names: BTreeMap<Uuid, String> = project
        .documents()
        .map(|d| match on_disk.get(&d.uuid) {
            Some(name) if !with_project => (d.uuid, name.clone()),
            _ => (d.uuid, d.file_name()),
        })
        .collect();
    let mut files = encode_scoped(project, only, &|d| names[&d.uuid].clone())
        .map_err(|e| CommandError::internal(e.to_string()))?;
    if only.is_some() {
        let file = project_file_after(folder, project, only, &unsaved)
            .map_err(|e| CommandError::internal(e.to_string()))?;
        if let Some((name, bytes)) = file {
            files.retain(|(rel, _)| *rel != name);
            files.push((name, bytes));
        }
    }
    let mut saved = Saved::default();
    let mut after = on_disk.clone();
    let mut changes: Vec<Change> = Vec::new();

    if let Some(models) = &models {
        let documents = || {
            let all = project.documents().map(|d| d.uuid);
            all.filter(|d| only.is_none_or(|only| only == Scope::Document(*d)))
        };
        let footprints = documents().flat_map(|d| document_footprints(project, d));
        let looks = documents().flat_map(|d| document_looks(project, d));
        let mut wanted = Wanted::of(footprints, models.text).with_looks(looks, models.text);
        // One lost or damaged before this save is no reason to refuse the rest.
        saved.missing_models = (wanted.files())
            .filter(|(hash, path)| {
                let whole = || crate::models::whole(hash, path, models.text);
                !folder.join(path).is_file() && whole().is_none()
            })
            .map(|(hash, _)| hash.to_owned())
            .collect();
        wanted.retain(|hash| !saved.missing_models.iter().any(|m| m == hash));
        for (path, bytes) in crate::models::lacking(folder, &wanted, models.text)? {
            saved.written.push(path.clone());
            changes.push(Change {
                path,
                new: Some(bytes),
            });
        }
        if only.is_none() && project.props().missing.is_empty() {
            let edited =
                || (working.into_iter()).flat_map(|w| w.documents().map(move |d| (w, d.uuid)));
            let footprints = edited().flat_map(|(w, d)| document_footprints(w, d));
            let looks = edited().flat_map(|(w, d)| document_looks(w, d));
            let in_edits = Wanted::of(footprints, models.text).with_looks(looks, models.text);
            let used = wanted.and(in_edits);
            for path in crate::models::unused(folder, &used, models.kept)? {
                saved.deleted.push(path.clone());
                changes.push(Change { path, new: None });
            }
        }
    }

    // Deleted Documents' files.
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let doomed: Vec<Uuid> = on_disk
        .iter()
        .filter(|(uuid, name)| {
            // A missing Document's file is not REDA's to trash: undoing a relink leaves
            // the file it was relinked to where it is.
            project.document(**uuid).is_none()
                && project.missing_document(**uuid).is_none()
                && (with_project || files.iter().any(|(rel, _)| same(rel, name)))
        })
        .map(|(uuid, _)| *uuid)
        .collect();
    let mut to_trash = Vec::new();
    for uuid in doomed {
        let name = after.remove(&uuid).expect("listed above");
        let claimed = after
            .iter()
            .any(|(other, n)| project.document(*other).is_some() && same(n, &name));
        if trash.is_some() && !claimed && folder.join(&name).exists() {
            to_trash.push(name);
        }
    }

    // Renamed Documents' files: the old name goes, and the new one holds what this save
    // writes there, or the file as it is when it writes the Project file only.
    if with_project {
        for entry in project.documents() {
            let new = entry.file_name();
            let Some(old) = on_disk.get(&entry.uuid).filter(|old| **old != new) else {
                continue;
            };
            let path = folder.join(old);
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(io(&path, e)),
            };
            if !files.iter().any(|(rel, _)| *rel == new) {
                changes.push(Change {
                    path: new.clone(),
                    new: Some(bytes),
                });
            }
            saved.renamed.push(RenamedFile {
                from: old.clone(),
                to: new.clone(),
            });
            after.insert(entry.uuid, new);
        }
        // An old name another Document takes over holds that one now.
        let taken = |name: &String| {
            (changes.iter().any(|c| c.path == *name)) || files.iter().any(|(rel, _)| rel == name)
        };
        let gone: Vec<Change> = (saved.renamed.iter())
            .filter(|r| !taken(&r.from))
            .map(|r| Change {
                path: r.from.clone(),
                new: None,
            })
            .collect();
        changes.extend(gone);
    }

    if with_project {
        // Not the Project's own content: it hides REDA's working files from git.
        crate::fs::state_folder(folder).map_err(|e| io(&folder.join(".reda"), e))?;
        let (rel, bytes) = files.remove(0);
        let path = folder.join(&rel);
        if std::fs::read(&path).ok().as_ref() != Some(&bytes) {
            crate::fs::write_in_folder(&path, &bytes).map_err(|e| io(&path, e))?;
        }
        saved.written.push(rel);
    }
    let documents: BTreeMap<&String, Uuid> = names.iter().map(|(u, n)| (n, *u)).collect();
    for (path, bytes) in files {
        if let Some(uuid) = documents.get(&path) {
            after.insert(*uuid, path.clone());
        }
        saved.written.push(path.clone());
        changes.push(Change {
            path,
            new: Some(bytes),
        });
    }

    if let Some(change) = crate::recovery::rebased(folder, &changes, &unsaved) {
        changes.push(change);
    }

    let project_file = project_file_path(Path::new(""), &project.props().name);
    let writes_project = changes.iter().any(|c| Path::new(&c.path) == project_file);
    let check = |read: &dyn Fn(&str) -> std::io::Result<Vec<u8>>| {
        for (path, hash) in expected.into_iter().flatten() {
            let now = std::fs::read(folder.join(path)).map_err(|e| format!("{path}: {e}"))?;
            if reda_package::sha256_hex(&now) != *hash {
                return Err(format!("{path} changed outside REDA"));
            }
        }
        if !writes_project {
            return Ok(());
        }
        open_from(&project_file, |path| {
            // The Documents' files are not this save's when it writes the Project file only.
            if only.is_some() && path != project_file {
                return Err(LoadError::Missing(path.to_owned()));
            }
            read(&path.to_string_lossy()).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => LoadError::Missing(path.to_owned()),
                _ => LoadError::Io(path.to_owned(), e),
            })
        })
        .map(drop)
        .map_err(|e| e.to_string())
    };
    let left = transaction::commit(
        folder,
        changes,
        &to_trash,
        trash,
        &check,
        &mut Disk::default(),
    )?;
    saved.trashed = to_trash;
    saved.trashed.retain(|name| !left.contains(name));
    saved.not_trashed = left;
    *on_disk = after;
    Ok(saved)
}

/// The Project file as a save of `only` must leave it, when it isn't what is written anyway:
/// its `compatibility` tells of every file as it is on disk afterwards. Those in `unsaved`
/// are read from there, since the session's edits to them aren't in it.
fn project_file_after(
    folder: &Path,
    project: &Project,
    only: Option<Scope>,
    unsaved: &[Scope],
) -> Result<Option<(String, Vec<u8>)>, CanonicalError> {
    let name = format!("{}.{PROJECT_EXTENSION}", project.props().name);
    let path = folder.join(&name);
    let Ok(bytes) = read_bytes(&path) else {
        // It is new, or can't be read: then a save of it alone writes what the session knows.
        return Ok(None);
    };
    let left = |uuid: Uuid| {
        only != Some(Scope::Document(uuid)) && unsaved.contains(&Scope::Document(uuid))
    };
    let listed = |with: &BTreeSet<PathBuf>| {
        open_from(&path, |file| match file == path {
            true => Ok(bytes.clone()),
            false if with.contains(file) => read_bytes(file),
            false => Err(LoadError::Missing(file.to_owned())),
        })
        .map(|opened| opened.project)
    };
    let Ok(on_disk) = listed(&BTreeSet::new()) else {
        return Ok(None);
    };
    let edited = (on_disk.document_list().into_iter())
        .filter(|d| left(d.entry.uuid))
        .map(|d| folder.join(d.entry.file_name()))
        .collect::<BTreeSet<_>>();
    // One that can't be read back is taken as the session has it.
    let on_disk = match edited.is_empty() {
        true => on_disk,
        false => listed(&edited).unwrap_or(on_disk),
    };
    let project_too = only == Some(Scope::Project);
    let list = if project_too { project } else { &on_disk };
    let mut needed = Needed::of_list(list);
    for document in list.document_list() {
        let uuid = document.entry.uuid;
        match left(uuid) && on_disk.document(uuid).is_some() {
            true => needed.document(&on_disk, uuid),
            false => needed.document(project, uuid),
        }
    }
    let record = needed.record();
    if !project_too {
        let file: Option<ProjectFile> = parse(FileKind::Project, &path, &bytes).ok();
        if file.is_none_or(|f| f.compatibility.as_ref() == Some(&record)) {
            return Ok(None);
        }
    }
    Ok(Some((name, write_project_file_with(list, &record)?)))
}

/// The Footprint copies of Document `document` (its PCB Document's, or a Schematic Sheet's
/// part table copies, every alternate among them).
pub fn document_footprints(project: &Project, document: Uuid) -> Vec<&Footprint> {
    match project.document(document) {
        Some(entry) if entry.kind == DocumentKind::Pcb => project
            .pcb_document(document)
            .into_iter()
            .flat_map(|pcb| pcb.footprint_copies())
            .map(|c| &c.footprint)
            .collect(),
        Some(_) => project
            .schematic_sheet(document)
            .into_iter()
            .flat_map(|sheet| sheet.footprints())
            .map(|c| &c.footprint)
            .collect(),
        None => Vec::new(),
    }
}

/// The records in `models/` that say how the Parts in the Document `document` look: those of
/// a sheet's part table, or those a PCB's Components had when they were last synced.
pub fn document_looks(project: &Project, document: Uuid) -> Vec<&ModelHash> {
    let parts = project.schematic_sheet(document).into_iter();
    let parts = parts.flat_map(|sheet| sheet.parts().filter_map(|e| e.part.appearance.as_ref()));
    let placed = project.pcb_document(document).into_iter();
    let placed =
        placed.flat_map(|pcb| (pcb.footprints()).filter_map(|i| i.appearance.part.as_ref()));
    parts.chain(placed).collect()
}
