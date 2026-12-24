//! Bringing the open Project's files up to the current format on its first save.
//!
//! Opening migrates in memory only. The first save that finds a file of an older format on
//! disk must change them all at once, so it needs a yes: [`Plan`] says what would happen,
//! and [`apply`] does exactly that, once the caller names the plan's hash. In place, a
//! verified copy of the original files is made first ([`backup`]). To another folder, the
//! original files are that copy.

pub mod appearance;
pub(crate) mod backup;
pub mod inspect;
pub mod library;
pub mod restore;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};

use reda_command::{CommandError, NO_PROJECT, PartSource, Session, Timestamp, UserDirs};
use reda_model::{Body, ExtrudedBody, Object, Project, ProjectProps, Scope, Uuid};
use reda_package::sha256_hex;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::format::{FORMAT, LoadError, had_stand_ins, minimum_reda};
use crate::library::DiskParts;
use crate::store::{self, ModelTexts, SaveWith, Saved};
use crate::{fs, state};

pub use backup::{Backup, OwnerKind, Reason};

/// The reason in the details of a save refused for want of a yes.
pub const APPROVAL_REQUIRED: &str = "migration.approval_required";

/// The reason in the details of a save of some files that can't do without the edits of
/// others.
pub const SELECTION_INCOMPLETE: &str = "migration.selection_incomplete";

/// Where a yes to the plan leaves the files, and which edits go along.
#[derive(Clone, Debug, Default)]
pub struct Ask {
    /// The files whose edits are saved; `None` for every edit.
    pub only: Option<BTreeSet<Scope>>,
    /// Save As: the new folder. `None` replaces the files where they are.
    pub destination: Option<PathBuf>,
    /// Where the backup goes. `None` is where the last one went, or REDA's data folder.
    pub backup_root: Option<PathBuf>,
}

/// What upgrading the open Project's files does.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Plan {
    pub project: Uuid,
    /// The Project file.
    pub path: PathBuf,
    /// The format every file gets.
    pub to_format: u32,
    /// The Project's files on disk, the Project file first.
    pub files: Vec<PlannedFile>,
    /// The first REDA release that opens the Project afterwards. No older one does.
    pub minimum_reda: String,
    /// The files with unsaved edits that are saved along.
    pub edits: Vec<String>,
    /// The files with unsaved edits that stay unsaved: this save is of another file.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub edits_left: Vec<String>,
    /// Settings that mean nothing any more and go.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub retired: Vec<Retired>,
    /// How many Extruded Bodies the Footprints hold. Each keeps its outline, heights and
    /// Material as they are.
    pub extruded_bodies: usize,
    /// The STEP Models placed, by hash. Each stays the same file.
    pub step_models: Vec<String>,
    /// Models that are nowhere to be found. Their placements are kept.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_models: Vec<String>,
    /// What to look at, though none of it is lost.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Save As: the new folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination: Option<PathBuf>,
    /// The folder the backup goes under. Left out with a `destination`, and when none is
    /// known: then `backup_root` must name one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_root: Option<PathBuf>,
    /// Names this plan: `migration.apply` takes it back. Another plan has another.
    pub preview_hash: String,
}

/// A file with unsaved edits that the files to save can't do without.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct NeededFile {
    /// For `also`: a Document's UUID, or `"project"`.
    pub document: String,
    pub path: String,
    pub why: String,
}

/// One of the Project's files as it is on disk.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct PlannedFile {
    /// Relative to the Project folder.
    pub path: String,
    pub from_format: u32,
    pub sha256: String,
}

/// A setting the new format hasn't got.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Retired {
    pub setting: String,
    /// The Output Job that had it.
    pub output_job: String,
    pub why: String,
}

/// What an upgrade did.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Upgraded {
    /// The Project file, in the new folder after a Save As; the Library's folder; or the
    /// file by itself.
    pub path: PathBuf,
    /// The files, with what they held before and hold now.
    pub files: Vec<UpgradedFile>,
    /// The copy of the original files; left out with a `destination`, where they stay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<Backup>,
    /// What saving the Project did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved: Option<Saved>,
    /// The Project's plan that was carried out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<Plan>,
    /// The plan for a Library or a file by itself that was carried out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_plan: Option<library::LibraryPlan>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct UpgradedFile {
    pub path: String,
    /// Left out for a file that was not there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_format: Option<u32>,
    pub to_format: u32,
    /// The SHA-256 of what it held.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// The SHA-256 of what it holds.
    pub after: String,
}

/// The format number of a REDA file. REDA writes it first, so the start of the file is
/// enough for all but one that was edited by hand.
pub(crate) fn format_of(bytes: &[u8]) -> Option<u32> {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(64)]);
    let number = (start.trim_start().strip_prefix('{'))
        .and_then(|rest| rest.trim_start().strip_prefix("\"format\""))
        .and_then(|rest| rest.trim_start().strip_prefix(':'))
        .map(str::trim_start)
        .and_then(|rest| {
            let end = rest.find(|c: char| !c.is_ascii_digit())?;
            rest[..end].parse().ok()
        });
    number.or_else(|| {
        let file: Value = serde_json::from_slice(bytes).ok()?;
        file["format"].as_u64()?.try_into().ok()
    })
}

/// The open Project with its folder.
pub(crate) fn opened(session: &Session) -> Result<(&Project, &Path), CommandError> {
    let project =
        (session.project.as_ref()).ok_or_else(|| CommandError::unavailable(NO_PROJECT))?;
    let folder = (session.location.as_deref())
        .ok_or_else(|| CommandError::unavailable("the Project has no folder yet"))?;
    Ok((project, folder))
}

/// The Project's own files: the Project file, then the Documents' files as last read or
/// written.
fn tracked(session: &Session, project: &Project) -> Vec<String> {
    let file = store::project_file_path(Path::new(""), &project.props().name);
    std::iter::once(file.to_string_lossy().into_owned())
        .chain(session.files_on_disk.values().cloned())
        .collect()
}

fn read_if_there(path: &Path) -> Result<Option<Vec<u8>>, CommandError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(CommandError::internal(format!(
            "reading {}: {e}",
            path.display()
        ))),
    }
}

/// Whether any of the Project's files on disk is of an older format, so that a save of
/// `only`, or of all, needs a yes first. A file that can't be read stops only a save that
/// writes it: the others can still be saved.
pub(crate) fn is_needed(session: &Session, only: Option<Scope>) -> Result<bool, CommandError> {
    let (project, folder) = opened(session)?;
    let own = match only {
        None => None,
        Some(Scope::Document(uuid)) => session.files_on_disk.get(&uuid).cloned(),
        Some(_) => store::project_file_path(Path::new(""), &project.props().name)
            .to_str()
            .map(str::to_owned),
    };
    for name in tracked(session, project) {
        let written = only.is_none() || own.as_ref() == Some(&name);
        match is_older(&folder.join(name)) {
            Ok(true) => return Ok(true),
            Err(e) if written => return Err(e),
            Ok(false) | Err(_) => {}
        }
    }
    Ok(false)
}

/// Whether the file at `path` is of an older format; one that isn't there is not.
fn is_older(path: &Path) -> Result<bool, CommandError> {
    use std::io::Read as _;
    let mut start = Vec::new();
    match std::fs::File::open(path) {
        Ok(file) => (file.take(64).read_to_end(&mut start))
            .map_err(|e| CommandError::internal(format!("reading {}: {e}", path.display())))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => {
            return Err(CommandError::internal(format!(
                "reading {}: {e}",
                path.display()
            )));
        }
    };
    let format = match format_of(&start) {
        Some(format) => Some(format),
        None => format_of(&read_if_there(path)?.unwrap_or_default()),
    };
    Ok(format.is_some_and(|format| format < FORMAT))
}

/// The refusal of a save that needs a yes, with the plan it is asked for.
pub(crate) fn approval_required(plan: &Plan) -> CommandError {
    let from: BTreeSet<u32> = plan.files.iter().map(|f| f.from_format).collect();
    let from: Vec<String> = from
        .iter()
        .filter(|f| **f < FORMAT)
        .map(u32::to_string)
        .collect();
    let mut error = CommandError::rejected(format!(
        "the Project's files are of format {} and saving makes them format {FORMAT}, which no \
         REDA before {} opens. Nothing was written. Run migration.preview to see what \
         changes, then migration.apply with its preview_hash and approval to save",
        from.join(" and "),
        plan.minimum_reda,
    ));
    error.details = Some(json!({"reason": APPROVAL_REQUIRED, "plan": plan}));
    error
}

/// The plan for `ask`, or `None` when every file is of the current format already.
pub(crate) fn plan(session: &Session, ask: &Ask) -> Result<Option<Plan>, CommandError> {
    let (project, folder) = opened(session)?;
    let mut files = Vec::new();
    let mut retired = Vec::new();
    for name in tracked(session, project) {
        let Some(bytes) = read_if_there(&folder.join(&name))? else {
            continue;
        };
        if files.is_empty()
            && let Ok(file) = serde_json::from_slice::<Value>(&bytes)
        {
            retired = had_stand_ins(&file)
                .into_iter()
                .map(|output_job| Retired {
                    setting: "step.stand_ins".into(),
                    output_job,
                    why: "STEP exports no longer make up boxes for Footprints without a Body; \
                          they list them instead"
                        .into(),
                })
                .collect();
        }
        files.push(PlannedFile {
            from_format: format_of(&bytes).unwrap_or(FORMAT),
            sha256: sha256_hex(&bytes),
            path: name,
        });
    }
    if files.iter().all(|f| f.from_format >= FORMAT) {
        return Ok(None);
    }
    let destination = match &ask.destination {
        Some(to) => Some(checked_destination(to, folder)?),
        None => None,
    };
    let after = candidate(session, ask.only.as_ref())?;
    let (edits, edits_left) = edits(session, project, ask.only.as_ref());
    let content = Content::of(session, &after);
    let mut plan = Plan {
        project: project.uuid(),
        path: store::project_file_path(folder, &project.props().name),
        to_format: FORMAT,
        minimum_reda: minimum_reda(&after),
        files,
        edits,
        edits_left,
        retired,
        extruded_bodies: content.extruded_bodies,
        step_models: content.step_models,
        missing_models: content.missing_models,
        warnings: content.warnings,
        backup_root: match destination {
            Some(_) => None,
            None => backup_root(session, ask.backup_root.as_deref()),
        },
        destination,
        preview_hash: String::new(),
    };
    let text = serde_json::to_vec(
        &json!({"plan": plan, "only": ask.only.as_ref().map(|s| format!("{s:?}"))}),
    )
    .map_err(|e| CommandError::internal(e.to_string()))?;
    plan.preview_hash = sha256_hex(&text);
    Ok(Some(plan))
}

/// The files with unsaved edits, in saved and left ones.
fn edits(
    session: &Session,
    project: &Project,
    only: Option<&BTreeSet<Scope>>,
) -> (Vec<String>, Vec<String>) {
    let (mut saved, mut left) = (Vec::new(), Vec::new());
    for scope in session.history.dirty_scopes() {
        let Some(name) = file_name(project, scope) else {
            continue;
        };
        match only.is_none_or(|only| only.contains(&scope)) {
            true => saved.push(name),
            false => left.push(name),
        }
    }
    (saved, left)
}

/// The file of the Project that `scope` is; none for a Library element, which is saved to
/// its own Library, and a Document that is no longer there.
fn file_name(project: &Project, scope: Scope) -> Option<String> {
    match scope {
        Scope::Project => Some(format!(
            "{}.{}",
            project.props().name,
            store::PROJECT_EXTENSION
        )),
        Scope::Document(uuid) => project.document(uuid).map(|entry| entry.file_name()),
        Scope::Element(_) => None,
    }
}

/// What the Footprints of a Project hold.
#[derive(Default)]
struct Content {
    extruded_bodies: usize,
    step_models: Vec<String>,
    missing_models: Vec<String>,
    warnings: Vec<String>,
}

impl Content {
    fn of(session: &Session, project: &Project) -> Content {
        let mut content = Content::default();
        // Many copies of a Footprint share their Bodies.
        let mut known: HashMap<ExtrudedBody, Option<String>> = HashMap::new();
        let mut steps: BTreeMap<String, String> = BTreeMap::new();
        for document in project.documents() {
            let mut named = BTreeSet::new();
            for footprint in store::document_footprints(project, document.uuid) {
                for body in &footprint.bodies {
                    let body = match body {
                        Body::Extruded(body) => body,
                        Body::Model(body) => {
                            if body.native.is_none() {
                                steps.insert(body.model.to_string(), body.file_name.clone());
                            }
                            continue;
                        }
                    };
                    content.extruded_bodies += 1;
                    let fault = (known.entry(body.clone()))
                        .or_insert_with(|| reda_3d::extrusion(body).err());
                    if let Some(why) = fault
                        && named.insert(body.uuid)
                    {
                        content.warnings.push(format!(
                            "{}: Body {} of Footprint {} has no exact solid ({why}). It is \
                             kept as it is, and neither the 3D view nor a STEP export has it",
                            document.file_name(),
                            body.uuid,
                            footprint.name,
                        ));
                    }
                }
            }
        }
        let parts = DiskParts::new(session);
        for (hash, file_name) in steps {
            if parts.model_text(&hash).is_none() {
                content.missing_models.push(hash.clone());
                content.warnings.push(format!(
                    "the Model {file_name} ({hash}) is missing. Its placements are kept"
                ));
            }
            content.step_models.push(hash);
        }
        content
    }
}

/// Where a backup goes unless `asked` says: where the last one went, or the data folder.
fn backup_root(session: &Session, asked: Option<&Path>) -> Option<PathBuf> {
    if let Some(root) = asked {
        return Some(std::path::absolute(root).unwrap_or_else(|_| root.to_owned()));
    }
    let dirs = session.user_dirs.as_ref()?;
    let last = state::read(dirs).upgrade_backup_root;
    Some(last.unwrap_or_else(|| own_backup_root(dirs)))
}

/// The folder for backups in REDA's data folder, which those of the settings always go to.
pub(crate) fn own_backup_root(dirs: &UserDirs) -> PathBuf {
    dirs.data.join("upgrade-backups")
}

/// The folder a Save As makes, once it can: it is empty or not there, and not in the
/// Project it copies.
fn checked_destination(to: &Path, from: &Path) -> Result<PathBuf, CommandError> {
    let to = std::path::absolute(to).unwrap_or_else(|_| to.to_owned());
    let from = std::path::absolute(from).unwrap_or_else(|_| from.to_owned());
    if to.starts_with(&from) {
        return Err(CommandError::invalid_params(
            "/destination",
            format!("{} is in the Project's own folder", to.display()),
        ));
    }
    crate::commands::project::check_free_folder(&to)?;
    Ok(to)
}

/// The Project as an upgrade that saves the edits of `only` leaves it on disk: what is
/// there now in the new format, with those files' edits. The other edits stay in the
/// session, unsaved.
fn candidate(session: &Session, only: Option<&BTreeSet<Scope>>) -> Result<Project, CommandError> {
    let (project, folder) = opened(session)?;
    let Some(only) = only else {
        return reread(
            project.props().name.as_str(),
            encoded(project)?,
            &mut |_| None,
        );
    };
    let file = store::project_file_path(folder, &project.props().name);
    let on_disk = match store::open(&file) {
        Ok(opened) => opened.project,
        // The Project file itself is new: there is nothing to leave as it was.
        Err(LoadError::Missing(_)) => {
            let why = "the Project file isn't on disk";
            return Err(incomplete(everything_else(session, project, only, why)));
        }
        Err(e) => return Err(e.into()),
    };
    let needed = needed(session, project, &on_disk, only);
    if !needed.is_empty() {
        return Err(incomplete(needed));
    }
    let internal = || CommandError::internal("a file of the Project can't be written");
    let old = encoded(&on_disk)?;
    // The Project file says which Documents there are and what their files are called.
    let list = match only.contains(&Scope::Project) {
        true => project,
        false => &on_disk,
    };
    let mut files = BTreeMap::new();
    for entry in list.documents() {
        let scope = Scope::Document(entry.uuid);
        let bytes = match only.contains(&scope) {
            true => store::encode_scope(project, scope),
            false => (on_disk.document(entry.uuid))
                .and_then(|entry| old.get(&entry.file_name()).cloned()),
        };
        files.insert(entry.file_name(), bytes.ok_or_else(internal)?);
    }
    let name = file.file_name().unwrap_or_default();
    files.insert(
        name.to_string_lossy().into_owned(),
        store::encode_scope(list, Scope::Project).ok_or_else(internal)?,
    );
    reread(project.props().name.as_str(), files, &mut |why| {
        let rest = everything_else(session, project, only, &why);
        (!rest.is_empty()).then(|| incomplete(rest))
    })
}

/// The files with unsaved edits that the edits of `only` can't be saved without, those that
/// these need in turn included.
fn needed(
    session: &Session,
    project: &Project,
    on_disk: &Project,
    only: &BTreeSet<Scope>,
) -> Vec<NeededFile> {
    let mut needed: BTreeMap<Scope, String> = BTreeMap::new();
    let mut left: Vec<Scope> = only.iter().copied().collect();
    while let Some(scope) = left.pop() {
        for (scope, why) in needed_by(session, project, on_disk, scope) {
            if !only.contains(&scope) && !needed.contains_key(&scope) {
                needed.insert(scope, why);
                left.push(scope);
            }
        }
    }
    (needed.into_iter())
        .filter_map(|(scope, why)| needed_file(project, scope, why))
        .collect()
}

fn needed_by(
    session: &Session,
    project: &Project,
    on_disk: &Project,
    scope: Scope,
) -> Vec<(Scope, String)> {
    let mut out = Vec::new();
    match scope {
        Scope::Project => {
            for entry in project.documents() {
                if on_disk.document(entry.uuid).is_none() {
                    let why = format!(
                        "the Project file lists {}, whose own file isn't saved yet",
                        entry.title
                    );
                    out.push((Scope::Document(entry.uuid), why));
                }
            }
        }
        Scope::Document(uuid) => {
            if on_disk.document(uuid).is_none() {
                let title = project.document(uuid).map_or("the file", |d| &d.title);
                let why = format!("only the Project file makes {title} part of the Project");
                out.push((Scope::Project, why));
            }
            // A Footprint whose Component isn't in the saved schematic would be taken off
            // the board by the next Sync.
            let Some(pcb) = project.pcb_document(uuid) else {
                return out;
            };
            let components = |project: &Project, sheet: Uuid| -> BTreeSet<Uuid> {
                (project.schematic_sheet(sheet).into_iter())
                    .flat_map(|sheet| sheet.units().map(|unit| unit.component.uuid))
                    .collect()
            };
            let saved: BTreeSet<Uuid> = (on_disk.documents())
                .flat_map(|sheet| components(on_disk, sheet.uuid))
                .collect();
            let placed: BTreeMap<Uuid, &str> = (pcb.footprints())
                .filter_map(|f| Some((f.component.as_ref()?.uuid, f.designator.as_str())))
                .filter(|(component, _)| !saved.contains(component))
                .collect();
            for entry in project.documents() {
                let sheet = Scope::Document(entry.uuid);
                if placed.is_empty() || !session.history.is_dirty(sheet) {
                    continue;
                }
                let new = components(project, entry.uuid);
                let names: Vec<&str> = (placed.iter())
                    .filter(|(component, _)| new.contains(component))
                    .map(|(_, designator)| *designator)
                    .collect();
                if !names.is_empty() {
                    let why = format!(
                        "the board has {}, which only the unsaved {} has",
                        names.join(", "),
                        entry.title
                    );
                    out.push((sheet, why));
                }
            }
        }
        Scope::Element(_) => {}
    }
    out
}

/// Every file with unsaved edits but those of `only`.
fn everything_else(
    session: &Session,
    project: &Project,
    only: &BTreeSet<Scope>,
    why: &str,
) -> Vec<NeededFile> {
    (session.history.dirty_scopes().into_iter())
        .filter(|scope| !only.contains(scope))
        .filter_map(|scope| needed_file(project, scope, why.to_owned()))
        .collect()
}

fn needed_file(project: &Project, scope: Scope, why: String) -> Option<NeededFile> {
    Some(NeededFile {
        document: match scope {
            Scope::Document(uuid) => uuid.to_string(),
            _ => "project".into(),
        },
        path: file_name(project, scope)?,
        why,
    })
}

fn incomplete(needs: Vec<NeededFile>) -> CommandError {
    let reasons: Vec<String> = (needs.iter())
        .map(|n| format!("{} ({})", n.path, n.why))
        .collect();
    let mut error = CommandError::rejected(format!(
        "nothing was written: what is to be saved needs unsaved changes of {}. Name them in \
         `also` of migration.preview and migration.apply, or save the whole Project",
        reasons.join(" and of ")
    ));
    error.details = Some(json!({"reason": SELECTION_INCOMPLETE, "needs": needs}));
    error
}

fn encoded(project: &Project) -> Result<BTreeMap<String, Vec<u8>>, CommandError> {
    let files = store::encode(project).map_err(|e| CommandError::internal(e.to_string()))?;
    Ok(files
        .into_iter()
        .filter(|(name, _)| !name.starts_with(".reda/"))
        .collect())
}

/// The Project `files` hold, and the proof that they hold all of it: it is read from them
/// as an open would, and written again gives the same bytes. `refusal` may turn the reason
/// they can't be read into another error.
fn reread(
    name: &str,
    files: BTreeMap<String, Vec<u8>>,
    refusal: &mut dyn FnMut(String) -> Option<CommandError>,
) -> Result<Project, CommandError> {
    let file = store::project_file_path(Path::new(""), name);
    let opened = store::open_from(&file, |path| {
        let bytes = files.get(&*path.to_string_lossy());
        bytes
            .cloned()
            .ok_or_else(|| LoadError::Missing(path.to_owned()))
    })
    .map_err(|e| {
        refusal(e.to_string()).unwrap_or_else(|| {
            CommandError::internal(format!("the upgraded Project would not open again: {e}"))
        })
    })?;
    let again = encoded(&opened.project)?;
    for (path, bytes) in &files {
        // The Project file's record of what a reader needs follows from the other files.
        if *path != *file.to_string_lossy() && again.get(path) != Some(bytes) {
            return Err(CommandError::internal(format!(
                "{path} would not read back as it is, so nothing was changed"
            )));
        }
    }
    Ok(opened.project)
}

/// Carries out the plan for `ask`, which must still be the one `approved` names.
pub(crate) fn apply(
    session: &mut Session,
    ask: &Ask,
    approved: &str,
    now: Timestamp,
) -> Result<Upgraded, CommandError> {
    let plan = plan(session, ask)?.ok_or_else(|| {
        CommandError::rejected(format!(
            "every file of the Project is of format {FORMAT} already; project.save saves it"
        ))
    })?;
    if plan.preview_hash != approved {
        let mut error = CommandError::conflict(
            "the Project, its files or what was asked for changed since the preview, so \
             nothing was written. Look at the new plan",
        );
        error.details = Some(json!({"reason": "migration.plan_changed", "plan": plan}));
        return Err(error);
    }
    let after = candidate(session, ask.only.as_ref())?;
    let mut unsaved = session.history.dirty_scopes();
    unsaved.retain(|scope| (ask.only.as_ref()).is_some_and(|only| !only.contains(scope)));
    let (folder, backup, saved) = match &plan.destination {
        Some(to) => (to.clone(), None, save_as(session, &after, to, unsaved)?),
        None => {
            let (backup, saved) = replace(session, &after, &plan, unsaved, now)?;
            let (_, folder) = opened(session)?;
            (folder.to_owned(), Some(backup), saved)
        }
    };
    remember_backup_root(session, ask.backup_root.as_deref());
    match &ask.only {
        Some(only) => (only.iter()).for_each(|scope| session.history.mark_saved(*scope)),
        None => {
            session.history.mark_saved(Scope::Project);
            for document in after.documents() {
                session.history.mark_saved(Scope::Document(document.uuid));
            }
        }
    }
    let path = store::project_file_path(&folder, &after.props().name);
    let before: BTreeMap<&str, &PlannedFile> =
        plan.files.iter().map(|f| (f.path.as_str(), f)).collect();
    let files = (encoded(&after)?.into_iter())
        .map(|(path, bytes)| {
            let old = (saved.renamed.iter())
                .find(|r| r.to == path)
                .map_or(path.as_str(), |r| r.from.as_str());
            let old = before.get(old);
            UpgradedFile {
                from_format: old.map(|f| f.from_format),
                before: old.map(|f| f.sha256.clone()),
                to_format: FORMAT,
                after: sha256_hex(&bytes),
                path,
            }
        })
        .collect();
    Ok(Upgraded {
        path,
        files,
        backup,
        saved: Some(saved),
        plan: Some(plan),
        library_plan: None,
    })
}

/// The refusal of an upgrade with nowhere to copy the originals to; `instead` says what to
/// do.
fn backup_root_required(instead: &str) -> CommandError {
    let mut error = CommandError::rejected(format!(
        "the original files are copied aside before they are replaced, and there is no folder \
         for that here: {instead}"
    ));
    error.details = Some(json!({"reason": "migration.backup_root_required"}));
    error
}

/// Keeps `root` as the folder that is offered next time. Failing to remember it fails
/// nothing.
pub(crate) fn remember_backup_root(session: &Session, root: Option<&Path>) {
    if let (Some(root), Some(dirs)) = (root, &session.user_dirs) {
        let root = std::path::absolute(root).unwrap_or_else(|_| root.to_owned());
        let _ = state::update(dirs, |s| s.upgrade_backup_root = Some(root));
    }
}

/// Copies the original files aside, then replaces them as one save.
fn replace(
    session: &mut Session,
    after: &Project,
    plan: &Plan,
    unsaved: Vec<Scope>,
    now: Timestamp,
) -> Result<(Backup, Saved), CommandError> {
    let (project, folder) = opened(session)?;
    let folder = folder.to_owned();
    let root = plan.backup_root.as_deref().ok_or_else(|| {
        backup_root_required(
            "name one in `backup_root`, or a `destination` to save the upgraded Project in and \
             leave the original as it is",
        )
    })?;
    let originals = backup::of_project(project, &folder, plan)?;
    let open = |files: &Path| backup::open_project(files, &originals.opens);
    let backup = backup::make(root, &originals, &open, now, &mut || Ok(()))?;
    let expected = (plan.files.iter())
        .map(|f| (f.path.clone(), f.sha256.clone()))
        .collect();
    let saved = save(session, after, &folder, Some(&expected), unsaved)?;
    Ok((backup, saved))
}

/// Saves all of `after` into `folder`, which becomes the session's files. The session's
/// edits of `unsaved` aren't in it.
fn save(
    session: &mut Session,
    after: &Project,
    folder: &Path,
    expected: Option<&BTreeMap<String, String>>,
    unsaved: Vec<Scope>,
) -> Result<Saved, CommandError> {
    let trash = session.trash.clone();
    let parts = DiskParts::new(session);
    store::save_tracked(
        folder,
        after,
        None,
        &mut session.files_on_disk,
        SaveWith {
            trash: trash.as_deref(),
            models: Some(ModelTexts {
                text: &|hash| parts.model_text(hash),
                kept: &session.models,
            }),
            expected,
            working: session.project.as_ref().filter(|_| !unsaved.is_empty()),
            unsaved,
        },
    )
}

/// Writes all of `after` as a new Project in the folder `to`, with the Project Libraries
/// that are in the old folder, and moves the session there. The old folder isn't touched.
fn save_as(
    session: &mut Session,
    after: &Project,
    to: &Path,
    unsaved: Vec<Scope>,
) -> Result<Saved, CommandError> {
    let (_, from) = opened(session)?;
    let from = from.to_owned();
    let failed = |what: &str, path: &Path, e: std::io::Error| {
        CommandError::internal(format!(
            "{what} {}: {e}. The Project is as it was",
            path.display()
        ))
    };
    let name = to.file_name().ok_or_else(|| {
        CommandError::invalid_params("/destination", format!("{} names no folder", to.display()))
    })?;
    let parent = to.parent().unwrap_or(Path::new(""));
    // Everything is made beside the new folder, which then appears whole.
    let staging = parent.join(format!(".{}.reda-new", name.to_string_lossy()));
    if staging.exists() {
        std::fs::remove_dir_all(&staging).map_err(|e| failed("clearing", &staging, e))?;
    }
    let before = session.files_on_disk.clone();
    let before_libraries = after.props().libraries.clone();
    let make = |session: &mut Session| {
        std::fs::create_dir_all(&staging).map_err(|e| failed("creating", &staging, e))?;
        let mut after = after.clone();
        let mut props = after.props().clone();
        for library in &mut props.libraries {
            match library.split('/').next() {
                // One beside the Project stays where it is, found from the new folder.
                Some("..") => {
                    let at = std::path::absolute(from.join(&library));
                    if let Some(path) = at.ok().and_then(|at| relative(&normal(&at), to)) {
                        *library = path;
                    }
                }
                _ => {
                    for rel in backup::library_files(&from, library)? {
                        let file = from.join(&rel);
                        let bytes =
                            std::fs::read(&file).map_err(|e| failed("reading", &file, e))?;
                        let path = staging.join(rel);
                        fs::write_in_folder(&path, &bytes)
                            .map_err(|e| failed("writing", &path, e))?;
                    }
                }
            }
        }
        let mut tx = after.transaction();
        (tx.replace(Object::Project(props.clone())))
            .and_then(|()| tx.commit().map(drop))
            .map_err(|e| CommandError::internal(e.to_string()))?;
        session.files_on_disk.clear();
        let saved = save(session, &after, &staging, None, unsaved.clone())?;
        store::open(&store::project_file_path(&staging, &after.props().name))?;
        if to.exists() {
            std::fs::remove_dir(to).map_err(|e| failed("replacing", to, e))?;
        }
        std::fs::rename(&staging, to).map_err(|e| failed("creating", to, e))?;
        Ok((saved, props.libraries))
    };
    let (saved, libraries) = make(session).inspect_err(|_: &CommandError| {
        session.files_on_disk = before;
        let _ = std::fs::remove_dir_all(&staging);
    })?;
    session.location = Some(to.to_owned());
    let moved: BTreeMap<String, String> = (before_libraries.into_iter())
        .zip(libraries)
        .filter(|(old, new)| old != new)
        .collect();
    if let Some(project) = &mut session.project
        && !moved.is_empty()
    {
        // Where the Libraries are seen from isn't an edit to undo, and the edits that can be
        // undone or redone see them from the new folder too.
        let follow = |props: &mut ProjectProps| {
            for library in &mut props.libraries {
                if let Some(new) = moved.get(library) {
                    library.clone_from(new);
                }
            }
        };
        session.history.amend(Scope::Project, |object| {
            if let Object::Project(props) = object {
                follow(props);
            }
        });
        let mut props = project.props().clone();
        follow(&mut props);
        let mut tx = project.transaction();
        if tx.replace(Object::Project(props)).is_ok() {
            let _ = tx.commit();
        }
    }
    Ok(saved)
}

/// `path` without its `.` and `..`.
fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            part => out.push(part),
        }
    }
    out
}

/// `path` as seen from the folder `from`, `/`-separated; `None` when they are on different
/// drives. Both are absolute.
fn relative(path: &Path, from: &Path) -> Option<String> {
    let (path, from): (Vec<_>, Vec<_>) = (path.components().collect(), from.components().collect());
    let shared = path.iter().zip(&from).take_while(|(a, b)| a == b).count();
    if shared == 0 {
        return None;
    }
    let up = from[shared..].iter().map(|_| "..".to_owned());
    let down = (path[shared..].iter()).map(|c| c.as_os_str().to_string_lossy().into_owned());
    Some(up.chain(down).collect::<Vec<_>>().join("/"))
}
