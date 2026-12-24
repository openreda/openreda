//! Fab Presets: listing the presets there are, the Project's copies of them ("Update from
//! source", "Save as user preset"), adding and deleting copies, and editing a copy or a
//! user preset key by key (the Fab Preset pages).

use std::path::{Path, PathBuf};

use reda_command::{Command, CommandError, Context, Kind, Meta, NoParams, Registry};
use reda_model::{FabPreset, Object, PlacementCorrection, Project, ProjectFabPreset, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::fab_presets::{self, Available, Origin};
use crate::state;
use crate::upgrade::library::check_replace;

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(PresetList);
    registry.add(PresetAdd);
    registry.add(PresetDelete);
    registry.add(PresetSaveUser);
    registry.add(PresetRenameUser);
    registry.add(PresetDeleteUser);
    registry.add(PresetSourceDiff);
    registry.add(PresetUpdateFromSource);
    registry.add(PresetSet);
    registry.add(PresetSetUser);
}

/// Names one of the Project's Fab Preset copies.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresetRef {
    /// The Project copy's UUID.
    pub preset: Uuid,
}

fn copy(project: &Project, uuid: Uuid) -> Result<ProjectFabPreset, CommandError> {
    project
        .fab_preset(uuid)
        .cloned()
        .ok_or_else(|| CommandError::not_found(format!("the Project has no Fab Preset {uuid}")))
}

pub struct PresetList;

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct PresetListResult {
    /// The shipped presets, then the user's.
    pub presets: Vec<Available>,
    /// The New Project dialog's default: the last preset used, else Generic.
    pub default: String,
    /// User preset files that could not be read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl Command for PresetList {
    const META: Meta = Meta {
        id: "fab_preset.list",
        title: "List Fab Presets",
        description: "Lists the Fab Presets a new Project or a job can use: the shipped \
                      Generic, JLCPCB, PCBWay and OSH Park, then the user's `.redafab` presets. \
                      `default` is the last one used for a new Project, else Generic.",
        category: "output",
        icon: "fab_preset",
        kind: Kind::File,
    };
    type Params = NoParams;
    type Output = PresetListResult;

    fn needs(&self, _params: &serde_json::Value) -> Vec<reda_command::Need> {
        vec![reda_command::Need::own(reda_command::Permission::Read)]
    }

    fn run(&self, cx: &mut Context<'_>, _: NoParams) -> Result<PresetListResult, CommandError> {
        let dirs = cx.user_dirs();
        let (presets, warnings) = fab_presets::available(dirs);
        let last = dirs.and_then(|d| state::read(d).last_fab_preset);
        let default = last
            .and_then(|name| {
                presets
                    .iter()
                    .find(|a| a.preset.name.eq_ignore_ascii_case(&name))
                    .map(|a| a.preset.name.clone())
            })
            .unwrap_or_else(|| reda_output::GENERIC_NAME.into());
        Ok(PresetListResult {
            presets,
            default,
            warnings,
        })
    }
}

/// What a Command that creates a copy returns.
#[derive(Debug, Serialize, JsonSchema)]
pub struct CopyCreated {
    /// The new copy's UUID.
    pub uuid: Uuid,
}

pub struct PresetAdd;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresetAddParams {
    /// The preset to copy: a shipped preset or one of the user's.
    pub name: String,
}

impl Command for PresetAdd {
    const META: Meta = Meta {
        id: "fab_preset.add",
        title: "Add Fab Preset to Project",
        description: "Copies a shipped or user Fab Preset into the Project, so Output Jobs \
                      can use it and it travels with the Project.",
        category: "output",
        icon: "fab_preset_add",
        kind: Kind::Edit,
    };
    type Params = PresetAddParams;
    type Output = CopyCreated;

    fn run(&self, cx: &mut Context<'_>, p: PresetAddParams) -> Result<CopyCreated, CommandError> {
        let preset = fab_presets::find_or_fail("/name", &p.name, cx.user_dirs())?.preset;
        let uuid = cx.new_id();
        cx.tx()?
            .insert(Object::FabPreset(ProjectFabPreset::new(uuid, preset)))?;
        Ok(CopyCreated { uuid })
    }
}

pub struct PresetDelete;

impl Command for PresetDelete {
    const META: Meta = Meta {
        id: "fab_preset.delete",
        title: "Remove Fab Preset from Project",
        description: "Deletes one of the Project's Fab Preset copies. A copy an Output Job \
                      uses is refused.",
        category: "output",
        icon: "delete",
        kind: Kind::Edit,
    };
    type Params = PresetRef;
    type Output = ();

    fn run(&self, cx: &mut Context<'_>, p: PresetRef) -> Result<(), CommandError> {
        let project = cx.project()?;
        let preset = copy(project, p.preset)?;
        if let Some(job) = project.output_jobs().find(|j| j.fab_preset == p.preset) {
            return Err(CommandError::rejected(format!(
                "the Output Job {:?} uses the Fab Preset {:?}",
                job.name, preset.name
            )));
        }
        cx.tx()?.remove(p.preset)?;
        Ok(())
    }
}

pub struct PresetSaveUser;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresetSaveUserParams {
    /// The Project copy to save.
    pub preset: Uuid,
    /// The user preset's name; defaults to the copy's name. A shipped preset's name is
    /// refused, and a user preset of the same name is replaced.
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PresetSaveUserResult {
    /// The `.redafab` file written.
    pub path: PathBuf,
}

impl Command for PresetSaveUser {
    const META: Meta = Meta {
        id: "fab_preset.save_user",
        title: "Save as User Preset",
        description: "Saves one of the Project's Fab Preset copies as a user preset, a \
                      `.redafab` file in the per-user config folder, so new Projects can \
                      use it.",
        category: "output",
        icon: "save",
        kind: Kind::File,
    };
    type Params = PresetSaveUserParams;
    type Output = PresetSaveUserResult;

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: PresetSaveUserParams,
    ) -> Result<PresetSaveUserResult, CommandError> {
        let mut preset = copy(cx.project()?, p.preset)?.preset();
        if let Some(name) = p.name {
            preset.name = name.trim().to_owned();
        }
        let dirs = user_dirs(cx)?.clone();
        let session = cx.session()?;
        let path = fab_presets::save_user(&dirs, &preset, &|file| check_replace(session, file))?;
        Ok(PresetSaveUserResult { path })
    }
}

fn user_dirs<'c>(cx: &'c Context<'_>) -> Result<&'c reda_command::UserDirs, CommandError> {
    cx.user_dirs()
        .ok_or_else(|| CommandError::unavailable("there is no per-user config folder"))
}

pub struct PresetRenameUser;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresetRenameUserParams {
    /// The user preset's name (case does not matter).
    pub name: String,
    /// Its new name: a file name, and not a shipped preset's or another user preset's.
    pub new_name: String,
}

impl Command for PresetRenameUser {
    const META: Meta = Meta {
        id: "fab_preset.rename_user",
        title: "Rename User Fab Preset",
        description: "Renames one of the user's Fab Presets and its `.redafab` file. Project \
                      copies keep the old name, so they no longer update from it.",
        category: "output",
        icon: "rename",
        kind: Kind::File,
    };
    type Params = PresetRenameUserParams;
    type Output = PresetSaveUserResult;

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: PresetRenameUserParams,
    ) -> Result<PresetSaveUserResult, CommandError> {
        let dirs = user_dirs(cx)?.clone();
        let session = cx.session()?;
        let replaces = |file: &Path| check_replace(session, file);
        let path = fab_presets::rename_user(&dirs, &p.name, &p.new_name, &replaces)?;
        Ok(PresetSaveUserResult { path })
    }
}

pub struct PresetDeleteUser;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresetDeleteUserParams {
    /// The user preset's name (case does not matter).
    pub name: String,
}

impl Command for PresetDeleteUser {
    const META: Meta = Meta {
        id: "fab_preset.delete_user",
        title: "Delete User Fab Preset",
        description: "Moves one of the user's Fab Presets, its `.redafab` file, to the OS \
                      trash. Project copies of it stay.",
        category: "output",
        icon: "delete",
        kind: Kind::File,
    };
    type Params = PresetDeleteUserParams;
    type Output = PresetSaveUserResult;

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: PresetDeleteUserParams,
    ) -> Result<PresetSaveUserResult, CommandError> {
        let (_, path) = fab_presets::user_preset(user_dirs(cx)?, &p.name)?;
        let trash = cx
            .session()?
            .trash
            .clone()
            .ok_or_else(|| CommandError::unavailable("there is no trash to move it to"))?;
        trash.trash(&path).map_err(|e| {
            CommandError::internal(format!("moving {} to the trash: {e}", path.display()))
        })?;
        Ok(PresetSaveUserResult { path })
    }
}

/// One field where a Project copy and its source differ.
#[derive(Debug, PartialEq, Serialize, JsonSchema)]
pub struct FieldChange {
    /// The field, such as `rules.clearance`, `gerber.x2_attributes` or `bom`.
    pub field: String,
    /// The Project copy's value.
    pub project: Value,
    /// The source's value.
    pub source: Value,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SourceDiff {
    /// Where the source preset comes from.
    pub origin: Origin,
    /// Every field that differs; empty when the copy is up to date.
    pub changes: Vec<FieldChange>,
    /// Corrections specific to this Project that the update keeps in their original order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kept_placement_corrections: Vec<PlacementCorrection>,
}

/// The fields that differ between two presets, rules and Gerber switches one by one.
fn diff(project: &FabPreset, source: &FabPreset) -> Vec<FieldChange> {
    let to_value = |p: &FabPreset| serde_json::to_value(p).expect("presets serialise");
    let (Value::Object(a), Value::Object(b)) = (to_value(project), to_value(source)) else {
        unreachable!("a preset serialises as an object");
    };
    // A field left out (such as empty `stackup` seeds) compares as `null`, and as an
    // empty object against one that is set.
    let empty = Value::Object(Default::default());
    let mut changes = vec![];
    for key in union(&a, &b) {
        let (a, b) = (a.get(key), b.get(key));
        let is_object = |v: Option<&Value>| v.is_none_or(Value::is_object);
        match (a, b) {
            (a, b) if is_object(a) && is_object(b) => {
                let (Value::Object(inner_a), Value::Object(inner_b)) =
                    (a.unwrap_or(&empty), b.unwrap_or(&empty))
                else {
                    unreachable!("both are objects");
                };
                for inner in union(inner_a, inner_b) {
                    let (va, vb) = (
                        inner_a.get(inner).cloned().unwrap_or(Value::Null),
                        inner_b.get(inner).cloned().unwrap_or(Value::Null),
                    );
                    if va != vb {
                        changes.push(FieldChange {
                            field: format!("{key}.{inner}"),
                            project: va,
                            source: vb,
                        });
                    }
                }
            }
            (a, b) if a != b => changes.push(FieldChange {
                field: key.clone(),
                project: a.cloned().unwrap_or(Value::Null),
                source: b.cloned().unwrap_or(Value::Null),
            }),
            _ => {}
        }
    }
    changes
}

/// The keys of `a` in order, then those only `b` has.
fn union<'v>(
    a: &'v serde_json::Map<String, Value>,
    b: &'v serde_json::Map<String, Value>,
) -> impl Iterator<Item = &'v String> {
    a.keys().chain(b.keys().filter(|k| !a.contains_key(*k)))
}

/// The copy and the preset it came from.
fn with_source(
    cx: &Context<'_>,
    uuid: Uuid,
) -> Result<(ProjectFabPreset, Available), CommandError> {
    let copy = copy(cx.project()?, uuid)?;
    let source = fab_presets::find(&copy.name, cx.user_dirs()).ok_or_else(|| {
        CommandError::not_found(format!(
            "the Fab Preset {:?} this copy came from no longer exists",
            copy.name
        ))
    })?;
    Ok((copy, source))
}

/// Keep Project order, replace shared matches in place, then append the new source rows.
fn merged_source(copy: &ProjectFabPreset, mut source: Available) -> (FabPreset, SourceDiff) {
    let mut incoming = std::mem::take(&mut source.preset.placement_corrections);
    let mut kept = Vec::new();
    let mut merged = Vec::new();
    for row in &copy.placement_corrections {
        let matcher = row.matcher();
        if let Some(index) = incoming
            .iter()
            .position(|r| r.matcher().same_match(&matcher))
        {
            merged.push(incoming.remove(index));
        } else {
            kept.push(row.clone());
            merged.push(row.clone());
        }
    }
    merged.append(&mut incoming);
    source.preset.placement_corrections = merged;
    let preview = SourceDiff {
        origin: source.origin,
        changes: diff(&copy.preset(), &source.preset),
        kept_placement_corrections: kept,
    };
    (source.preset, preview)
}

pub struct PresetSourceDiff;

impl Command for PresetSourceDiff {
    const META: Meta = Meta {
        id: "fab_preset.source_diff",
        title: "Preview Update from Source",
        description: "Compares one of the Project's Fab Preset copies with the shipped or \
                      user preset of the same name it came from, field by field. \
                      `fab_preset.update_from_source` applies the result.",
        category: "output",
        icon: "fab_preset",
        kind: Kind::Query,
    };
    type Params = PresetRef;
    type Output = SourceDiff;

    fn run(&self, cx: &mut Context<'_>, p: PresetRef) -> Result<SourceDiff, CommandError> {
        let (copy, source) = with_source(cx, p.preset)?;
        Ok(merged_source(&copy, source).1)
    }
}

pub struct PresetUpdateFromSource;

impl Command for PresetUpdateFromSource {
    const META: Meta = Meta {
        id: "fab_preset.update_from_source",
        title: "Update from Source",
        description: "Updates one of the Project's Fab Preset copies with the current \
                      values of the preset it came from, after `fab_preset.source_diff` has \
                      shown what changes. Local placement matches the source lacks are kept. The board's own rules are not touched; use \
                      `pcb.rules.apply_fab_preset` for those. Returns the changes.",
        category: "output",
        icon: "fab_preset_update",
        kind: Kind::Edit,
    };
    type Params = PresetRef;
    type Output = SourceDiff;

    fn run(&self, cx: &mut Context<'_>, p: PresetRef) -> Result<SourceDiff, CommandError> {
        let (copy, source) = with_source(cx, p.preset)?;
        let (preset, preview) = merged_source(&copy, source);
        if !preview.changes.is_empty() {
            let updated = ProjectFabPreset::new(copy.uuid, preset);
            cx.tx()?.replace(Object::FabPreset(updated))?;
        }
        Ok(preview)
    }
}

pub struct PresetSet;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresetSetParams {
    /// The Project copy's UUID.
    pub preset: Uuid,
    /// Preset keys to change. Sections such as `rules` and `gerber` change only the keys
    /// supplied. `constructions` is an object keyed by case-insensitive Construction name.
    /// Each value replaces or adds the named Construction, and null removes it.
    /// `placement_corrections` replaces the whole list, with integer base units or unit
    /// strings for rotation and offsets. The preset name cannot be set.
    pub values: Value,
}

impl Command for PresetSet {
    const META: Meta = Meta {
        id: "fab_preset.set",
        title: "Edit Fab Preset Copy",
        description: "Changes keys of one of the Project's Fab Preset copies, as its pages \
                      in Project Settings do. Sections change only the keys they name. \
                      The source preset is not touched.",
        category: "output",
        icon: "fab_preset",
        kind: Kind::Edit,
    };
    type Params = PresetSetParams;
    type Output = ();

    fn run(&self, cx: &mut Context<'_>, p: PresetSetParams) -> Result<(), CommandError> {
        let copy = copy(cx.project()?, p.preset)?;
        let edited = fab_presets::edited(&copy.preset(), &p.values)?;
        if edited != copy.preset() {
            cx.tx()?
                .replace(Object::FabPreset(ProjectFabPreset::new(copy.uuid, edited)))?;
        }
        Ok(())
    }
}

pub struct PresetSetUser;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresetSetUserParams {
    /// The user preset's name (case does not matter).
    pub name: String,
    /// Preset keys to change, as `fab_preset.set` takes them.
    pub values: Value,
}

impl Command for PresetSetUser {
    const META: Meta = Meta {
        id: "fab_preset.set_user",
        title: "Edit User Fab Preset",
        description: "Changes keys of one of the user's Fab Presets and writes its \
                      `.redafab` file, as its pages in Preferences do. Project copies of it \
                      change only with Update from Source.",
        category: "output",
        icon: "fab_preset",
        kind: Kind::File,
    };
    type Params = PresetSetUserParams;
    type Output = PresetSaveUserResult;

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: PresetSetUserParams,
    ) -> Result<PresetSaveUserResult, CommandError> {
        let dirs = user_dirs(cx)?.clone();
        let session = cx.session()?;
        let replaces = |file: &Path| check_replace(session, file);
        let path = fab_presets::edit_user(&dirs, &p.name, &p.values, &replaces)?;
        Ok(PresetSaveUserResult { path })
    }
}
