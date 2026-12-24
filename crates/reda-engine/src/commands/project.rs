//! `project.new`, `project.open`, `project.save` and `project.close`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use reda_command::permission::{Permission, Place};
use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, NO_PROJECT, Need, Registry,
    Session, Unavailable,
};
use reda_library::Origin as LibraryOrigin;
use reda_library::board_template::{BoardTemplateChoice, Frame};
use reda_model::{
    BoardTemplate, DocumentEntry, DocumentKind, FabPreset, Object, PcbDocument, Project,
    ProjectFabPreset, ProjectProps, Scope, Uuid,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::DocumentRef;
use super::board_template::{SeededTemplate, create, find_board_template};
use crate::builders::add_document;
use crate::library::scan_registered;
use crate::{fab_presets, state, store, upgrade};

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(ProjectNew);
    registry.add(ProjectOpen);
    registry.add(ProjectSave);
    registry.add(ProjectClose);
    registry.add(super::project_recover::ProjectRecover);
}

/// The title of the first sheet of a new Project.
const FIRST_SHEET_TITLE: &str = "Sheet 1";

/// What `project.new` and `project.open` return.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectSummary {
    pub uuid: Uuid,
    pub name: String,
    /// The Project file.
    pub path: PathBuf,
    /// In Project order.
    pub documents: Vec<DocumentEntry>,
    /// Documents the Project file lists whose files are missing; left out when there are
    /// none. They are not open, and the Project file keeps listing them until
    /// `document.relink` gives one a file or `document.delete` removes it. A missing PCB
    /// Document still takes the Project's one place: `document.add {kind: pcb}` is
    /// refused until then.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<DocumentEntry>,
    /// The Output Jobs, by name, for `output.job.run`; left out when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_jobs: Vec<JobEntry>,
    /// Impedance Profile rows whose stored solve differs from what the solver gives now,
    /// as after a solver refinement; `project.open` reports them and re-solves in memory,
    /// so rules and checks use the new figures at once. Nothing is written on open: the
    /// new figures reach the file when the PCB is next saved. Left out when none moved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub impedance_moved: Vec<reda_pcb::impedance::profiles::Moved>,
    /// A save of this Project that was interrupted and has now been undone or finished, so
    /// its files belong together again; left out when there was none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovered_save: Option<store::transaction::Recovered>,
    /// Initial board identities, included when the Project was just created.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seeded: Option<SeededBoard>,
}

/// The objects seeded by board creation, including children of the Layer and Stackup tables.
/// Physical rows follow board order. Rule rows follow kind and scope, independent of UUIDs.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SeededBoard {
    preset: Uuid,
    board: Uuid,
    layer_set: Uuid,
    stackup: Uuid,
    outline: Option<Uuid>,
    layers: Vec<Uuid>,
    dielectrics: Vec<Uuid>,
    via_types: Vec<Uuid>,
    rules: Vec<Uuid>,
    /// What the Board Template wrote; left out for a board made without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) template: Option<SeededTemplate>,
}

impl SeededBoard {
    pub(super) fn new(pcb: &PcbDocument, preset: Uuid) -> Self {
        let mut rules: Vec<_> = pcb.rules().collect();
        rules.sort_by_key(|r| (r.kind, &r.scope));
        Self {
            preset,
            board: pcb.setup().uuid,
            layer_set: pcb.layers().uuid,
            stackup: pcb.stackup().uuid,
            outline: pcb.outline().map(|o| o.uuid),
            layers: pcb.layers().layers.iter().map(|l| l.uuid).collect(),
            dielectrics: pcb.stackup().dielectrics().map(|d| d.uuid).collect(),
            via_types: pcb.stackup().via_types.iter().map(|v| v.uuid).collect(),
            rules: rules.into_iter().map(|r| r.uuid).collect(),
            template: None,
        }
    }
}

/// An Output Job as `project.new` and `project.open` list it.
#[derive(Debug, Serialize, JsonSchema)]
pub struct JobEntry {
    pub uuid: Uuid,
    pub name: String,
}

fn summary(session: &Session, missing: Vec<DocumentEntry>) -> ProjectSummary {
    let project = session.project.as_ref().expect("a Project is open");
    let folder = session.location.as_deref().unwrap_or(Path::new(""));
    let mut output_jobs: Vec<JobEntry> = project
        .output_jobs()
        .map(|job| JobEntry {
            uuid: job.uuid,
            name: job.name.clone(),
        })
        .collect();
    output_jobs.sort_by_key(|job| job.name.to_lowercase());
    ProjectSummary {
        uuid: project.uuid(),
        name: project.props().name.clone(),
        path: store::project_file_path(folder, &project.props().name),
        documents: project.documents().cloned().collect(),
        missing,
        output_jobs,
        impedance_moved: Vec::new(),
        recovered_save: None,
        seeded: None,
    }
}

pub struct ProjectNew;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectNewParams {
    /// The folder in which the Project's own folder `<path>/<name>/` is created.
    pub path: PathBuf,
    /// The Project name: its folder name and the stem of its `.reda` file.
    pub name: String,
    /// The Fab Preset that seeds the board's rules and names the first Output Job: a
    /// shipped preset (Generic, JLCPCB, PCBWay, OSH Park) or one of the user's `.redafab` presets.
    /// Defaults to Generic.
    #[serde(default)]
    pub fab_preset: Option<String>,
    /// The PCB Document's copper Layer count, from 2 to 32. Left out, it is the
    /// template's suggested count when `board_template` is given, and 2 otherwise.
    #[serde(default)]
    #[schemars(range(min = 2, max = 32))]
    pub layers: Option<u8>,
    /// Named physical build in the chosen Fab Preset. Defaults to its build for this count.
    pub construction: Option<String>,
    /// The Board Template to start the board from, by Library element UUID, at these
    /// values and without these objects; left out for a board with no outline yet. A
    /// Project Library's template is not available to a new Project.
    #[serde(default)]
    pub board_template: Option<BoardTemplateChoice>,
}

impl Command for ProjectNew {
    const META: Meta = Meta {
        id: "project.new",
        title: "New Project",
        description: "Creates a Project called `name` in the folder `<path>/<name>/`, writes \
                      it to disk and opens it: a first Schematic Sheet titled \"Sheet 1\", a \
                      PCB Document whose rules are seeded from `fab_preset` (default \
                      Generic), optionally a board made from a Board Template \
                      (`board_template`), and one Output Job named after the preset. With a \
                      template and no `layers`, the template's suggested layer count is \
                      used. A folder that exists and is not empty is refused.",
        category: "project",
        icon: "project_new",
        kind: Kind::File,
    };
    type Params = ProjectNewParams;
    type Output = ProjectSummary;

    /// It writes to the folder of its name in `path`, and nowhere else.
    fn needs(&self, params: &serde_json::Value) -> Vec<Need> {
        let text = |name: &str| params.get(name).and_then(serde_json::Value::as_str);
        let folder = PathBuf::from(text("path").unwrap_or_default());
        let folder = match text("name") {
            Some(name) => folder.join(name),
            None => folder,
        };
        vec![Need::new(Permission::FileWrite, Place::Path(folder))]
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ProjectNewParams,
    ) -> Result<ProjectSummary, CommandError> {
        check_file_stem(&p.name).map_err(|why| CommandError::invalid_params("/name", why))?;
        let folder = p.path.join(&p.name);
        let preset_name = p.fab_preset.as_deref().unwrap_or(reda_output::GENERIC_NAME);
        let preset = fab_presets::find_or_fail("/fab_preset", preset_name, cx.user_dirs())?.preset;
        let template = match &p.board_template {
            None => None,
            Some(choice) => Some(new_project_template(cx, choice)?),
        };
        let layers = p
            .layers
            .or(template.as_ref().map(|(_, frame)| frame.suggested_layers))
            .unwrap_or(2);
        check_free_folder(&folder)?;

        let (project, seeded_template) = build_project(
            cx,
            p.name,
            preset,
            template.as_ref().map(|(t, f)| (t, f)),
            layers,
            p.construction.as_deref(),
        )?;
        std::fs::create_dir_all(&folder)
            .map_err(|e| CommandError::internal(format!("creating {}: {e}", folder.display())))?;
        store::save(&folder, &project, None)?;

        let session = cx.session()?;
        session.history.clear();
        session.history.mark_all_saved();
        if let Some(dirs) = &session.user_dirs {
            let name = project.fab_presets().next().map(|p| p.name.clone());
            // The dialog's default is a convenience; failing to remember it fails nothing.
            let _ = state::update(dirs, |s| s.last_fab_preset = name);
        }
        session.files_on_disk = files_of(&project);
        let mut project = project;
        take_open_elements(session, &mut project);
        session.project = Some(project);
        session.location = Some(folder);
        let mut out = summary(session, vec![]);
        let project = session.project.as_ref().expect("just installed");
        let mut seeded = SeededBoard::new(
            project.pcb().expect("new Project has a PCB"),
            project.fab_presets().next().expect("seeded preset").uuid,
        );
        seeded.template = seeded_template;
        out.seeded = Some(seeded);
        Ok(out)
    }
}

/// The template `choice` names, from the Libraries a new Project can see (user and
/// Starter), evaluated and validated.
fn new_project_template(
    cx: &mut Context<'_>,
    choice: &BoardTemplateChoice,
) -> Result<(BoardTemplate, Frame), CommandError> {
    let index = scan_registered(cx.session()?);
    let pointer = "/board_template/element";
    let (library, template) = find_board_template(&index, choice.element)
        .map_err(|e| CommandError::invalid_params(pointer, e.message))?;
    if library.origin == LibraryOrigin::Project {
        return Err(CommandError::invalid_params(
            pointer,
            format!(
                "{} is in the Project Library {}, which is not available to a new Project",
                template.name, library.info.name
            ),
        ));
    }
    let frame = create::frame_for(template, choice)?;
    Ok((template.clone(), frame))
}

/// Moves the Library elements open in the old Project, or on the workbench, into
/// `project`: they stay open, with their undo stacks, while Projects come and go.
fn take_open_elements(session: &mut Session, project: &mut Project) {
    let old = session.project.take().or(session.workbench.take());
    for (source, element) in old.iter().flat_map(|p| p.elements()) {
        // A Project fresh from disk has no open elements, so this cannot clash.
        let _ = project.open_element(source, element.clone());
    }
}

/// A new Project in memory, built in one transaction with the same builders as
/// `document.add`, `fab_preset.add`, `output.job.add` and `pcb.board_outline.add_rect`.
fn build_project(
    cx: &mut Context<'_>,
    name: String,
    preset: FabPreset,
    template: Option<(&BoardTemplate, &Frame)>,
    layers: u8,
    construction: Option<&str>,
) -> Result<(Project, Option<SeededTemplate>), CommandError> {
    let mut project = Project::new(ProjectProps {
        uuid: cx.new_id(),
        name: name.clone(),
        documents: vec![],
        libraries: vec![],
        properties: Default::default(),
        erc: Default::default(),
        schematic: Default::default(),
        reannotate: None,
        library_update: None,
        missing: vec![],
    });
    let sheet = DocumentEntry {
        uuid: cx.new_id(),
        kind: DocumentKind::Schematic,
        name: name.clone(),
        title: FIRST_SHEET_TITLE.into(),
    };
    let pcb = DocumentEntry {
        uuid: cx.new_id(),
        kind: DocumentKind::Pcb,
        name: name.clone(),
        title: name,
    };
    let board =
        reda_pcb::new_board_from_preset(pcb.uuid, &preset, layers, construction, || cx.new_id())?;
    let copy = ProjectFabPreset::new(cx.new_id(), preset);
    let job = reda_output::new_job(cx.new_id(), copy.name.clone(), pcb.uuid, copy.uuid);
    let document = pcb.uuid;

    let mut tx = project.transaction();
    add_document(&mut tx, sheet)?;
    add_document(&mut tx, pcb)?;
    for object in board {
        tx.insert(object)?;
    }
    tx.insert(Object::FabPreset(copy))?;
    tx.insert(Object::OutputJob(job))?;
    let seeded = match template {
        None => None,
        Some((template, frame)) => {
            let mut w = create::Building { tx: &mut tx, cx };
            Some(create::write(&mut w, document, template, frame)?)
        }
    };
    tx.commit()?;
    Ok((project, seeded))
}

pub struct ProjectOpen;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectOpenParams {
    /// The `.reda` file, or the Project folder that holds `<folder name>.reda`.
    pub path: PathBuf,
}

impl Command for ProjectOpen {
    const META: Meta = Meta {
        id: "project.open",
        title: "Open Project",
        description: "Opens the Project at `path`: its `.reda` file or its folder. Any \
                      Project already open is closed without saving. Documents whose files \
                      are missing are reported in `missing` and stay out of the open \
                      Project; the Project file keeps listing them until `document.relink` \
                      or `document.delete`. A save that was interrupted is undone or \
                      finished first, and reported in `recovered_save`; when files changed \
                      outside REDA since, the Project is refused and `project.recover` \
                      settles it.",
        category: "project",
        icon: "project_open",
        kind: Kind::File,
    };
    type Params = ProjectOpenParams;
    type Output = ProjectSummary;

    fn needs(&self, params: &serde_json::Value) -> Vec<reda_command::Need> {
        reda_command::Need::reads(params, &["path"])
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ProjectOpenParams,
    ) -> Result<ProjectSummary, CommandError> {
        let trash = cx.session()?.trash.clone();
        let file = store::resolve_project_file(&p.path);
        let (mut opened, recovered) = store::open_settled(&file, trash.as_deref())?;
        let impedance_moved = resolve_impedance(&mut opened.project);
        let session = cx.session()?;
        super::zone_fill::load_caches(&mut opened.project, &opened.folder, &session.files);
        session.files_on_disk = files_of(&opened.project);
        take_open_elements(session, &mut opened.project);
        session.project = Some(opened.project);
        session.location = Some(opened.folder);
        session.history.clear();
        let mut summary = summary(session, opened.missing);
        summary.impedance_moved = impedance_moved;
        summary.recovered_save = recovered;
        Ok(summary)
    }
}

/// Re-solves the Impedance Profiles of a PCB just read from its file
/// and returns the rows whose stored record
/// moved. The stored figures are a record, not an input: where any moved, the settled
/// Stackup goes into memory so the rules, the checks and the Stackup read what a solve
/// gives now. It goes in outside the undo history, so the Project is not marked as
/// changed and nothing is written until the PCB is next saved.
pub(crate) fn resolve_impedance(
    project: &mut Project,
) -> Vec<reda_pcb::impedance::profiles::Moved> {
    use reda_pcb::impedance::profiles::{moved, settled};
    let Some(pcb) = project.pcb() else {
        return Vec::new();
    };
    let moved = moved(pcb);
    let document = pcb.uuid;
    let Some(stack) = settled(pcb).filter(|_| !moved.is_empty()) else {
        return moved;
    };
    let mut tx = project.transaction();
    // A Stackup the file holds fits the PCB it came with; were the settled one refused,
    // the stored figures would stay, as before.
    if tx
        .replace(Object::Stackup(reda_model::InDocument::new(
            document, stack,
        )))
        .is_ok()
    {
        let _ = tx.commit();
    }
    moved
}

pub struct ProjectSave;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectSaveParams {
    /// Saves only this file: a Document's UUID, or `"project"` for the Project file.
    /// Omitted, every file is saved (Save All).
    #[serde(default)]
    pub document: Option<DocumentRef>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectSaveResult {
    /// The Project file.
    pub path: PathBuf,
    /// Paths are relative to the Project folder.
    #[serde(flatten)]
    pub saved: store::Saved,
}

impl Command for ProjectSave {
    const META: Meta = Meta {
        id: "project.save",
        title: "Save All",
        description: "Writes the Project file and every Document to the Project folder. \
                      With `document`, writes only that Document's file, or only the \
                      Project file for `\"project\"`. Saving the Project file also renames \
                      the files of renamed Documents and sends those of deleted Documents \
                      to the OS trash. The Models the saved Documents' Footprints place \
                      are written to `models/`, and a whole-Project save deletes those no \
                      Document places. The save changes every file it is to change or none: \
                      one that is interrupted is undone when the Project is next opened, or \
                      finished if every file was in place. A Project whose files are of an \
                      older format isn't saved: that is `rejected` with reason \
                      `migration.approval_required` and the plan, which `migration.apply` \
                      carries out.",
        category: "project",
        icon: "save_all",
        kind: Kind::File,
    };
    type Params = ProjectSaveParams;
    type Output = ProjectSaveResult;

    fn needs(&self, _params: &serde_json::Value) -> Vec<reda_command::Need> {
        vec![reda_command::Need::project(
            reda_command::Permission::FileWrite,
        )]
    }

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        match cx.project {
            Some(_) => Ok(()),
            None => Err(Unavailable {
                reason: NO_PROJECT.into(),
            }),
        }
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ProjectSaveParams,
    ) -> Result<ProjectSaveResult, CommandError> {
        let only = p.document.map(|d| d.0);
        let session = cx.session()?;
        let project = session
            .project
            .as_ref()
            .ok_or_else(|| CommandError::unavailable(NO_PROJECT))?;
        let folder = session
            .location
            .clone()
            .ok_or_else(|| CommandError::unavailable("the Project has no folder yet"))?;
        if let Some(Scope::Document(uuid)) = only
            && project.document(uuid).is_none()
        {
            return Err(CommandError::not_found(format!(
                "no Document has UUID {uuid}"
            )));
        }
        if upgrade::is_needed(session, only)? {
            let ask = upgrade::Ask {
                only: only.map(|scope| BTreeSet::from([scope])),
                ..upgrade::Ask::default()
            };
            if let Some(plan) = upgrade::plan(session, &ask)? {
                return Err(upgrade::approval_required(&plan));
            }
        }
        std::fs::create_dir_all(&folder)
            .map_err(|e| CommandError::internal(format!("creating {}: {e}", folder.display())))?;
        let project =
            (session.project.as_ref()).ok_or_else(|| CommandError::unavailable(NO_PROJECT))?;
        let trash = session.trash.clone();
        let parts = crate::library::DiskParts::new(session);
        let mut unsaved = session.history.dirty_scopes();
        unsaved.retain(|scope| only.is_some_and(|only| only != *scope));
        let saved = store::save_tracked(
            &folder,
            project,
            only,
            &mut session.files_on_disk,
            store::SaveWith {
                trash: trash.as_deref(),
                models: Some(store::ModelTexts {
                    text: &|hash| reda_command::PartSource::model_text(&parts, hash),
                    kept: &session.models,
                }),
                unsaved,
                ..store::SaveWith::default()
            },
        )?;
        let path = store::project_file_path(&folder, &project.props().name);
        match only {
            Some(scope) => session.history.mark_saved(scope),
            // Open Library elements are saved to their Libraries, not with the Project.
            None => {
                session.history.mark_saved(Scope::Project);
                for document in project.documents() {
                    session.history.mark_saved(Scope::Document(document.uuid));
                }
            }
        }
        Ok(ProjectSaveResult { path, saved })
    }
}

pub struct ProjectClose;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectCloseParams {}

/// What `project.close` returns.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectCloseResult {
    /// The Project file of the Project closed.
    pub path: PathBuf,
}

impl Command for ProjectClose {
    const META: Meta = Meta {
        id: "project.close",
        title: "Close Project",
        description: "Closes the open Project without saving: unsaved changes to its files \
                      are dropped, and its files stay as last saved. Library elements open \
                      for editing stay open, with their unsaved changes and undo history.",
        category: "project",
        icon: "close",
        kind: Kind::File,
    };
    type Params = ProjectCloseParams;
    type Output = ProjectCloseResult;

    fn needs(&self, _params: &serde_json::Value) -> Vec<reda_command::Need> {
        vec![reda_command::Need::own(reda_command::Permission::DraftEdit)]
    }

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        match cx.project {
            Some(_) => Ok(()),
            None => Err(Unavailable {
                reason: NO_PROJECT.into(),
            }),
        }
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        _: ProjectCloseParams,
    ) -> Result<ProjectCloseResult, CommandError> {
        let session = cx.session()?;
        let project = session
            .project
            .take()
            .ok_or_else(|| CommandError::unavailable(NO_PROJECT))?;
        let folder = session.location.take().unwrap_or_default();
        let path = store::project_file_path(&folder, &project.props().name);
        session.files_on_disk.clear();
        // Only the open Library elements' stacks stay.
        session.history.clear();
        for (source, element) in project.elements() {
            // The workbench starts empty, so this cannot clash.
            let _ = super::elements::holder(session).open_element(source, element.clone());
        }
        Ok(ProjectCloseResult { path })
    }
}

/// Every Document's file name, by UUID.
fn files_of(project: &Project) -> BTreeMap<Uuid, String> {
    project
        .documents()
        .map(|d| (d.uuid, d.file_name()))
        .collect()
}

/// Checks that `name` can be a file stem on every OS REDA runs on.
pub(crate) fn check_file_stem(name: &str) -> Result<(), String> {
    const RESERVED: &[char] = &['/', '\\', '<', '>', ':', '"', '|', '?', '*'];
    if name.trim().is_empty() {
        return Err("the name is empty".into());
    }
    if name == "." || name == ".." {
        return Err(format!("{name:?} cannot be a file name"));
    }
    if let Some(c) = name
        .chars()
        .find(|c| RESERVED.contains(c) || c.is_control())
    {
        return Err(format!(
            "the name contains {c:?}, which file names cannot hold"
        ));
    }
    if name.ends_with(['.', ' ']) {
        return Err("the name cannot end in a dot or a space".into());
    }
    Ok(())
}

/// A new Project's folder must not exist, or be empty.
pub(crate) fn check_free_folder(folder: &Path) -> Result<(), CommandError> {
    match std::fs::read_dir(folder) {
        Ok(mut entries) => match entries.next() {
            None => Ok(()),
            Some(_) => Err(CommandError::rejected(format!(
                "{} exists and is not empty",
                folder.display()
            ))),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) if folder.exists() => Err(CommandError::rejected(format!(
            "{} exists and is not an empty folder",
            folder.display()
        ))),
        Err(e) => Err(CommandError::internal(format!(
            "reading {}: {e}",
            folder.display()
        ))),
    }
}
