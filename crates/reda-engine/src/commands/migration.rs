//! `migration.preview` and `migration.apply`: bringing a Project of an older format up to
//! the current one, which its first save needs a yes for.

use std::collections::BTreeSet;
use std::path::PathBuf;

use reda_command::{Command, CommandError, Context, Kind, Meta, Need, Permission, Registry};
use reda_library::ElementKind;
use reda_model::{Scope, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::DocumentRef;
use crate::format::FORMAT;
use crate::upgrade::appearance::{self, AppearancePlan};
use crate::upgrade::library::{LibraryAsk, LibraryPlan, target};
use crate::upgrade::{self, Ask, Plan, Upgraded};

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(MigrationPreview);
    registry.add(MigrationApply);
}

/// The scopes `document` and `also` name, which must be files of the open Project; `None`
/// for all of them.
fn scopes(
    cx: &mut Context<'_>,
    document: Option<DocumentRef>,
    also: &[DocumentRef],
) -> Result<Option<BTreeSet<Scope>>, CommandError> {
    let Some(document) = document else {
        if !also.is_empty() {
            return Err(CommandError::invalid_params(
                "/also",
                "is for saving more than one `document`; without that, all are saved",
            ));
        }
        return Ok(None);
    };
    let only: BTreeSet<Scope> = std::iter::once(&document)
        .chain(also)
        .map(|d| d.0)
        .collect();
    for scope in &only {
        if let Scope::Document(uuid) = scope
            && cx.project()?.document(*uuid).is_none()
        {
            return Err(CommandError::not_found(format!(
                "no Document has UUID {uuid}"
            )));
        }
    }
    Ok(Some(only))
}

/// Refuses what only the upgrade of a Project takes.
fn only_for_a_project(documents: bool, destination: &Option<PathBuf>) -> Result<(), CommandError> {
    let name = match (documents, destination) {
        (true, _) => "/document",
        (false, Some(_)) => "/destination",
        (false, None) => return Ok(()),
    };
    Err(CommandError::invalid_params(
        name,
        "is for the open Project, not for a Library or a file by itself",
    ))
}

/// Reports how far a long upgrade is, and stops it when the caller asked for that.
fn tick(cx: &Context<'_>, done: usize, of: usize, file: &str) -> Result<(), CommandError> {
    cx.progress(done as f64, Some(of as f64), file);
    cx.check_cancelled()
}

/// What an upgrade is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MigrationKind {
    /// The file format of the open Project.
    Document,
    /// The file format of a Library or of a file by itself.
    Library,
    /// Native Models in the place of the STEP Models that the open Project shows.
    Appearance,
}

impl MigrationKind {
    /// Refuses this kind for parameters that ask for another, and gives the one meant.
    fn of(kind: Option<MigrationKind>, library: bool) -> Result<MigrationKind, CommandError> {
        let given = match library {
            true => MigrationKind::Library,
            false => MigrationKind::Document,
        };
        match kind {
            None => Ok(given),
            Some(MigrationKind::Appearance) if !library => Ok(MigrationKind::Appearance),
            Some(kind) if kind == given => Ok(given),
            Some(MigrationKind::Library) => Err(CommandError::invalid_params(
                "/kind",
                "`library` needs a `library` or a `path`",
            )),
            Some(_) => Err(CommandError::invalid_params(
                "/kind",
                "is about the open Project, not a Library or a file by itself",
            )),
        }
    }
}

pub struct MigrationPreview;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MigrationPreviewParams {
    /// What the upgrade is about: `document` (the default), `library` (the default with
    /// `library` or `path`) or `appearance`.
    #[serde(default)]
    pub kind: Option<MigrationKind>,
    /// With `appearance`, only these Components, by UUID.
    #[serde(default)]
    pub components: Option<Vec<Uuid>>,
    /// With `appearance`, only these Footprint instances of those on the board alone.
    #[serde(default)]
    pub footprints: Option<Vec<Uuid>>,
    /// Saves the unsaved edits of only this file along: a Document's UUID, or `"project"`
    /// for the Project file. Every file changes format all the same. Left out, all edits
    /// are saved.
    #[serde(default)]
    pub document: Option<DocumentRef>,
    /// With `document`, more files whose unsaved edits are saved along. A refusal with
    /// reason `migration.selection_incomplete` lists in `needs` the ones it takes.
    #[serde(default)]
    pub also: Vec<DocumentRef>,
    /// Save As: a folder that is empty or isn't there yet, for a complete copy in the new
    /// format. The original stays as it is.
    #[serde(default)]
    pub destination: Option<PathBuf>,
    /// The folder to copy the original files under before they are replaced. Left out, the
    /// one used last, or `upgrade-backups` in REDA's data folder.
    #[serde(default)]
    pub backup_root: Option<PathBuf>,
    /// Upgrades files of this registered Library instead of the open Project.
    #[serde(default)]
    pub library: Option<Uuid>,
    /// Upgrades the Library in this folder, or this file by itself (a `.redafab`,
    /// `.redarules`, `.redaboard` or element file), instead of the open Project.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// With a Library, only these elements and the Symbols and Footprints of the same
    /// Library they are made of.
    #[serde(default)]
    pub elements: Vec<Uuid>,
    /// With a Library, only elements of these kinds and what they are made of. Without
    /// `elements` and `kinds`, all of it.
    #[serde(default)]
    pub kinds: Vec<ElementKind>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MigrationPreviewResult {
    /// The format this REDA writes.
    pub current_format: u32,
    /// What the upgrade does; left out when every file is of the current format.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<Plan>,
    /// What the upgrade of a Library or of a file by itself does; left out when every file
    /// asked for is of the current format.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_plan: Option<LibraryPlan>,
    /// The STEP Models of the open Project and the native ones that the registered Libraries
    /// offer for them, with `kind` `appearance`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub appearance: Option<AppearancePlan>,
}

impl Command for MigrationPreview {
    const META: Meta = Meta {
        id: "migration.preview",
        title: "Preview Format Upgrade",
        description: "Lists what saving the open Project in this REDA's file format would do \
                      when its files are of an older one: the files with their formats, the \
                      settings that go, what to look at, the first REDA release that opens \
                      it afterwards, and where the original files are copied. With \
                      `library` or `path` it is about a Library, some of its elements or a \
                      file by itself, which no upgrade of a Project ever changes. Changes \
                      nothing. With `kind` `appearance` it lists the STEP Models placed in the \
                      Project and the native Parts that the registered Libraries offer for \
                      each, with the evidence and each kind of difference apart; nothing is \
                      chosen, and `migration.apply` doesn't take it: each candidate names the \
                      Edit that does. The plan's `preview_hash` is what `migration.apply` takes.",
        category: "project",
        icon: "save_all",
        kind: Kind::File,
    };
    type Params = MigrationPreviewParams;
    type Output = MigrationPreviewResult;

    fn paths(&self) -> &'static [&'static str] {
        &["path", "destination", "backup_root"]
    }

    /// It needs the session to find the files, but only reads them.
    fn needs(&self, params: &serde_json::Value) -> Vec<Need> {
        let mut needs = vec![Need::own(Permission::Read)];
        needs.extend(Need::reads(params, &["path"]));
        needs
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: MigrationPreviewParams,
    ) -> Result<MigrationPreviewResult, CommandError> {
        let library = LibraryAsk {
            library: p.library,
            path: p.path,
            elements: p.elements,
            kinds: p.kinds,
            backup_root: p.backup_root.clone(),
        };
        let kind = MigrationKind::of(p.kind, library.is_given())?;
        if kind != MigrationKind::Appearance && (p.components.is_some() || p.footprints.is_some()) {
            let name = match p.components {
                Some(_) => "/components",
                None => "/footprints",
            };
            return Err(CommandError::invalid_params(
                name,
                "is for the kind `appearance`",
            ));
        }
        if kind == MigrationKind::Appearance {
            if p.document.is_some() || !p.also.is_empty() || p.destination.is_some() {
                return Err(CommandError::invalid_params(
                    "/kind",
                    "`appearance` writes no file, so it takes no `document`, `also` or \
                     `destination`",
                ));
            }
            let plan = appearance::plan(cx, p.components.as_deref(), p.footprints.as_deref())?;
            return Ok(MigrationPreviewResult {
                current_format: FORMAT,
                plan: None,
                library_plan: None,
                appearance: Some(plan),
            });
        }
        if library.is_given() {
            only_for_a_project(p.document.is_some() || !p.also.is_empty(), &p.destination)?;
            let target = target(cx.session()?, &library)?;
            return Ok(MigrationPreviewResult {
                current_format: FORMAT,
                plan: None,
                library_plan: target.plan(&mut |i, n, file| tick(cx, i, n, file))?,
                appearance: None,
            });
        }
        let ask = Ask {
            only: scopes(cx, p.document, &p.also)?,
            destination: p.destination,
            backup_root: p.backup_root,
        };
        Ok(MigrationPreviewResult {
            current_format: FORMAT,
            plan: upgrade::plan(cx.session()?, &ask)?,
            library_plan: None,
            appearance: None,
        })
    }
}

pub struct MigrationApply;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MigrationApplyParams {
    /// The `preview_hash` of the plan to carry out, from `migration.preview` or from a
    /// refused `project.save`.
    pub preview_hash: String,
    /// Must be `true`: whoever owns the Project agreed to the plan.
    pub approval: bool,
    /// As in the preview. `appearance` is refused: its Edits change the Project, and an
    /// ordinary save writes them.
    #[serde(default)]
    pub kind: Option<MigrationKind>,
    /// As in the preview.
    #[serde(default)]
    pub document: Option<DocumentRef>,
    /// As in the preview.
    #[serde(default)]
    pub also: Vec<DocumentRef>,
    /// As in the preview.
    #[serde(default)]
    pub destination: Option<PathBuf>,
    /// As in the preview.
    #[serde(default)]
    pub backup_root: Option<PathBuf>,
    /// As in the preview.
    #[serde(default)]
    pub library: Option<Uuid>,
    /// As in the preview.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// As in the preview.
    #[serde(default)]
    pub elements: Vec<Uuid>,
    /// As in the preview.
    #[serde(default)]
    pub kinds: Vec<ElementKind>,
}

impl Command for MigrationApply {
    const META: Meta = Meta {
        id: "migration.apply",
        title: "Upgrade File Format",
        description: "Saves the open Project in this REDA's file format as `migration.preview` \
                      planned, given the plan's `preview_hash` and `approval`. In place, the \
                      original files, `models/` and the Project Libraries in the folder are \
                      first copied under `backup_root` and the copy is read back and opened; \
                      then every file changes or none. With `destination` a complete copy is \
                      written there, the original stays as it is, and the copy is the open \
                      Project from then on. With `library` or `path` the files of a \
                      Library are upgraded, all or those of `elements` and `kinds`: a run \
                      that is stopped changes nothing, and the next one with the same plan \
                      goes on where it was. When anything changed since the preview it is a \
                      `conflict` with the new plan, and nothing is written.",
        category: "project",
        icon: "save_all",
        kind: Kind::File,
    };
    type Params = MigrationApplyParams;
    type Output = Upgraded;

    fn paths(&self) -> &'static [&'static str] {
        &["path", "destination", "backup_root"]
    }

    fn needs(&self, params: &serde_json::Value) -> Vec<Need> {
        let mut needs = Need::writes(params, &["destination", "backup_root", "path"]);
        let left_out = |name: &str| params.get(name).is_none_or(serde_json::Value::is_null);
        if !left_out("library") || !left_out("path") {
            // A registered Library, or the folder for backups that REDA knows.
            if !left_out("library") || left_out("backup_root") {
                needs.push(Need::own(Permission::FileWrite));
            }
            return needs;
        }
        if left_out("destination") {
            needs.push(Need::project(Permission::FileWrite));
            if left_out("backup_root") {
                needs.push(Need::own(Permission::FileWrite));
            }
        }
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: MigrationApplyParams) -> Result<Upgraded, CommandError> {
        if !p.approval {
            return Err(CommandError::rejected(
                "the plan wasn't approved, so nothing was written",
            ));
        }
        if p.kind == Some(MigrationKind::Appearance) {
            return Err(CommandError::invalid_params(
                "/kind",
                "`appearance` is not a change of format: use the `command` that \
                 `migration.preview` names for each candidate",
            ));
        }
        let now = cx.now();
        let library = LibraryAsk {
            library: p.library,
            path: p.path,
            elements: p.elements,
            kinds: p.kinds,
            backup_root: p.backup_root.clone(),
        };
        MigrationKind::of(p.kind, library.is_given())?;
        if library.is_given() {
            only_for_a_project(p.document.is_some() || !p.also.is_empty(), &p.destination)?;
            let target = target(cx.session()?, &library)?;
            let done =
                target.apply(&p.preview_hash, now, &mut |i, n, file| tick(cx, i, n, file))?;
            upgrade::remember_backup_root(cx.session()?, p.backup_root.as_deref());
            return Ok(Upgraded {
                path: done.plan.path.clone(),
                files: done.files,
                backup: Some(done.backup),
                saved: None,
                plan: None,
                library_plan: Some(done.plan),
            });
        }
        let ask = Ask {
            only: scopes(cx, p.document, &p.also)?,
            destination: p.destination,
            backup_root: p.backup_root,
        };
        upgrade::apply(cx.session()?, &ask, &p.preview_hash, now)
    }
}
