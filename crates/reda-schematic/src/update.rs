//! Library Status and Update from Library.
//!
//! `schematic.component.library_status` compares each placed Component's part-table copy
//! with its Part in the registered Libraries, aspect by aspect ([`status`]).
//! `schematic.component.update_preview` shows what an update would change, with a
//! `preview_hash`, and `schematic.component.update_from_library` applies it, failing with
//! `conflict` when the result no longer matches. Nothing updates on its own.
//!
//! Each Component takes Full Replace or any of the aspects Symbol, Fields, Footprints and
//! Appearance.
//! Taking only some writes a mixed part-table entry: the aspects not taken stay as they
//! were, and its status stays Library Differs for them. Wires never move.

mod cells;
mod diff;
mod look;
mod plan;
mod replace;
mod review;
mod status;

use std::collections::{BTreeMap, BTreeSet};

use reda_command::{Command, CommandError, Context, Kind, Meta, PartCopy};
use reda_model::library_update::{
    ComponentFieldMissing, FootprintChoice, LibraryFieldMissing, LibraryUpdateSettings,
    LocallyEdited,
};
use reda_model::local_edit::LocalEdit;
use reda_model::look::Likeness;
use reda_model::{InDocument, Object, PartEntry, Project, SchematicSheet, UnitInstance, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::component::ensure_entry;
use crate::natural_cmp;

pub use cells::{Cell, CellAction, CellCase};
pub use diff::{BodyChange, BodyPart, FootprintChange, FromTo, PartChange, footprint_change};
pub use look::{
    Held, Mixed, Unprinted, UpdateHost, gone_choices, look_changes, mix, needs_footprints,
    print_problems,
};
pub use plan::{Side, Sides, updated};
pub use replace::{
    KeepFields, ReplaceParams, ReplacePart, ReplacePartParams, ReplacePreview,
    ReplacePreviewResult, ReplaceRow, Replaced, replaced,
};
pub use review::{
    Mechanical, Reviewed, check_reviewed, has_native, has_step, to_review, unreviewed,
};
pub use status::{Aspect, ComponentStatus, LibraryStatus};

/// One placed Component: its Units with their sheets, in Document order, and the
/// part-table entry its first Unit uses, on `home`.
pub(crate) struct Placed<'a> {
    pub component: Uuid,
    pub units: Vec<(Uuid, &'a UnitInstance)>,
    pub home: &'a SchematicSheet,
    pub entry: &'a PartEntry,
}

impl Placed<'_> {
    fn designator(&self) -> &str {
        &self.units[0].1.designator
    }
}

/// Every placed Component of the top level, once each, by Designator in natural order.
pub(crate) fn placed_components(project: &Project) -> Vec<Placed<'_>> {
    let mut seen: BTreeMap<Uuid, Placed<'_>> = BTreeMap::new();
    for sheet in project
        .documents()
        .filter_map(|d| project.schematic_sheet(d.uuid))
    {
        for unit in sheet.units().filter(|u| u.component.path.is_empty()) {
            seen.entry(unit.component.uuid)
                .or_insert_with(|| Placed {
                    component: unit.component.uuid,
                    units: vec![],
                    home: sheet,
                    entry: sheet.part(unit.part).expect("a Unit's part entry exists"),
                })
                .units
                .push((sheet.uuid, unit));
        }
    }
    let mut placed: Vec<Placed<'_>> = seen.into_values().collect();
    placed.sort_by(|a, b| {
        natural_cmp(a.designator(), b.designator()).then(a.component.cmp(&b.component))
    });
    placed
}

/// Reads the registered Libraries for these Parts, in the same order.
pub type PartsOf<'a> = &'a dyn Fn(&[Uuid]) -> Vec<Result<PartCopy, CommandError>>;

/// Each placed Component with its Library copy (or why there is none).
fn compared<'a>(
    parts: PartsOf<'_>,
    placed: Vec<Placed<'a>>,
) -> Vec<(Placed<'a>, Result<PartCopy, CommandError>)> {
    let uuids: Vec<Uuid> = placed.iter().map(|p| p.entry.part.uuid).collect();
    placed.into_iter().zip(parts(&uuids)).collect()
}

/// The aspects in which `placed` differs from `copy`.
fn differs(placed: &Placed<'_>, copy: &PartCopy, alike: &dyn Likeness) -> Vec<Aspect> {
    let old_fps = status::entry_footprints(placed.home, placed.entry);
    let new_fps = status::copy_footprints(copy);
    let old = status::Content {
        part: &placed.entry.part,
        symbol: Some(&placed.entry.symbol),
        footprints: &old_fps,
    };
    let new = status::Content {
        part: &copy.part,
        symbol: copy.symbol.as_ref(),
        footprints: &new_fps,
    };
    old.differs(&new, alike)
}

fn component_status(
    placed: &Placed<'_>,
    copy: &Result<PartCopy, CommandError>,
    alike: &dyn Likeness,
) -> ComponentStatus {
    let (status, aspects, reason) = match copy {
        Err(e) => (LibraryStatus::SourceMissing, None, Some(e.message.clone())),
        Ok(copy) => {
            let aspects = differs(placed, copy, alike);
            if aspects.is_empty() {
                (LibraryStatus::UpToDate, None, None)
            } else {
                (LibraryStatus::LibraryDiffers, Some(aspects), None)
            }
        }
    };
    ComponentStatus {
        component: placed.component,
        designator: placed.designator().to_owned(),
        part: placed.entry.part.uuid,
        part_name: placed.entry.part.name.clone(),
        status,
        aspects,
        reason,
    }
}

/// One placed Component whose status is Library Differs.
pub(crate) struct Differing {
    pub designator: String,
    /// Its placed Units.
    pub units: Vec<Uuid>,
    pub aspects: Vec<Aspect>,
}

/// Every placed Component whose status is Library Differs: what ERC's
/// `library_out_of_date` reports.
pub(crate) fn library_differs(
    project: &Project,
    parts: PartsOf<'_>,
    alike: &dyn Likeness,
) -> Vec<Differing> {
    compared(parts, placed_components(project))
        .into_iter()
        .filter_map(|(placed, copy)| {
            let aspects = differs(&placed, copy.as_ref().ok()?, alike);
            (!aspects.is_empty()).then(|| Differing {
                designator: placed.designator().to_owned(),
                units: placed.units.iter().map(|(_, u)| u.uuid).collect(),
                aspects,
            })
        })
        .collect()
}

fn statuses(
    parts: PartsOf<'_>,
    placed: Vec<Placed<'_>>,
    alike: &dyn Likeness,
) -> Vec<ComponentStatus> {
    compared(parts, placed)
        .iter()
        .map(|(placed, copy)| component_status(placed, copy, alike))
        .collect()
}

/// Every placed Component's Library Status, as `schematic.component.library_status`
/// gives it, for front ends that show it without running a Command.
pub fn library_statuses(
    project: &Project,
    parts: PartsOf<'_>,
    alike: &dyn Likeness,
) -> Vec<ComponentStatus> {
    statuses(parts, placed_components(project), alike)
}

/// The placed Components `wanted` names, or every one; `invalid_params` at
/// `<param>/<i>` for a UUID no placed Component has.
fn chosen<'a>(
    project: &'a Project,
    wanted: Option<&[Uuid]>,
    param: &str,
) -> Result<Vec<Placed<'a>>, CommandError> {
    let mut placed = placed_components(project);
    if let Some(wanted) = wanted {
        for (i, component) in wanted.iter().enumerate() {
            if !placed.iter().any(|c| c.component == *component) {
                return Err(CommandError::invalid_params(
                    &format!("{param}/{i}"),
                    format!("no Component has UUID {component}"),
                ));
            }
        }
        placed.retain(|c| wanted.contains(&c.component));
    }
    Ok(placed)
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibraryStatusParams {
    /// The Components to compare, by UUID; every placed Component by default.
    pub components: Option<Vec<Uuid>>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct LibraryStatusResult {
    /// By Designator, in natural order.
    pub components: Vec<ComponentStatus>,
}

pub struct LibraryStatusQuery;

impl Command for LibraryStatusQuery {
    const META: Meta = Meta {
        id: "schematic.component.library_status",
        title: "Library Status",
        description: "Compares each placed Component's copy in the part table with its Part \
                      in the registered Libraries: `up_to_date`, `library_differs` naming \
                      the aspects that differ (`symbol`, `fields`, `footprints`, \
                      `appearance`), or \
                      `source_missing` when no registered Library holds the Part or an \
                      element it references. Preview an update with \
                      `schematic.component.update_preview`.",
        category: "schematic",
        icon: "library_update",
        kind: Kind::Query,
    };
    type Params = LibraryStatusParams;
    type Output = LibraryStatusResult;

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: LibraryStatusParams,
    ) -> Result<LibraryStatusResult, CommandError> {
        let project = cx.project()?;
        let placed = chosen(project, p.components.as_deref(), "/components")?;
        let parts = |uuids: &[Uuid]| cx.library_parts(uuids);
        let components = statuses(&parts, placed, cx);
        Ok(LibraryStatusResult { components })
    }
}

/// The aspects one Component takes.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentAspects {
    pub component: Uuid,
    pub aspects: Vec<Aspect>,
}

/// Settings that override the ones saved in the Project for this run. Each left out
/// takes the saved value, or its default.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsParams {
    pub library_field_missing: Option<LibraryFieldMissing>,
    pub component_field_missing: Option<ComponentFieldMissing>,
    pub locally_edited: Option<LocallyEdited>,
    /// The cells that may start as Update: field names, `component_type`, `in_bom` and
    /// `in_cpl`.
    pub fields_to_update: Option<Vec<String>>,
    pub add_new_footprints: Option<bool>,
    pub remove_missing_footprints: Option<bool>,
    pub footprint_choice: Option<FootprintChoice>,
    pub preserve_field_locations: Option<bool>,
    pub preserve_field_visibility: Option<bool>,
}

impl SettingsParams {
    /// `saved` with these overrides.
    pub fn over(&self, saved: &LibraryUpdateSettings) -> LibraryUpdateSettings {
        let mut s = saved.clone();
        macro_rules! take {
            ($($f:ident),*) => {$(if let Some(v) = &self.$f { s.$f = v.clone(); })*};
        }
        take!(
            library_field_missing,
            component_field_missing,
            locally_edited,
            add_new_footprints,
            remove_missing_footprints,
            footprint_choice,
            preserve_field_locations,
            preserve_field_visibility
        );
        if let Some(names) = &self.fields_to_update {
            s.fields_to_update = Some(names.clone());
        }
        s
    }
}

/// Which Components an update covers and how: what `update_preview` and
/// `update_from_library` share.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateParams {
    /// The Components to update, by UUID (Selected Parts Only); every placed Component by
    /// default. Up to Date ones are left out.
    pub components: Option<Vec<Uuid>>,
    /// Only the Components with a Unit on one of these sheets. A Component on several
    /// sheets is updated as a whole.
    pub sheets: Option<Vec<Uuid>>,
    /// Only the Components placed from these Library Parts, by UUID.
    pub parts: Option<Vec<Uuid>>,
    /// The aspects every Component takes; all four (Full Replace) by default.
    pub aspects: Option<Vec<Aspect>>,
    /// The aspects of single Components, over `aspects`.
    #[serde(default)]
    pub component_aspects: Vec<ComponentAspects>,
    /// Settings over the ones saved in the Project.
    pub settings: Option<SettingsParams>,
    /// What was looked at of each Component whose STEP Model gives way to a native one: the
    /// kinds in its `review`. Until all are named it is blocked.
    #[serde(default)]
    pub reviewed: Vec<Reviewed>,
}

/// One cell of one Component, for overriding how it starts.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CellRef {
    pub component: Uuid,
    /// The cell: a field's name, or `component_type`, `in_bom` or `in_cpl`.
    pub cell: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateFromLibraryParams {
    /// The `preview_hash` of the `schematic.component.update_preview` this applies, run
    /// with the same scope, aspects and settings.
    pub preview_hash: String,
    /// As for the preview.
    pub components: Option<Vec<Uuid>>,
    /// As for the preview.
    pub sheets: Option<Vec<Uuid>>,
    /// As for the preview.
    pub parts: Option<Vec<Uuid>>,
    /// As for the preview.
    pub aspects: Option<Vec<Aspect>>,
    /// As for the preview.
    #[serde(default)]
    pub component_aspects: Vec<ComponentAspects>,
    /// As for the preview. The settings used are saved in the Project.
    pub settings: Option<SettingsParams>,
    /// As for the preview, whose `preview_hash` is the same with and without it.
    #[serde(default)]
    pub reviewed: Vec<Reviewed>,
    /// Components of the preview left as they are.
    #[serde(default)]
    pub excluded_components: Vec<Uuid>,
    /// Cells rejected (Reject Selected): the Component keeps its value.
    #[serde(default)]
    pub excluded_cells: Vec<CellRef>,
    /// Cells updated (Update Selected): the Component takes the new default.
    #[serde(default)]
    pub updated_cells: Vec<CellRef>,
}

impl UpdateFromLibraryParams {
    fn scope(&self) -> UpdateParams {
        UpdateParams {
            components: self.components.clone(),
            sheets: self.sheets.clone(),
            parts: self.parts.clone(),
            aspects: self.aspects.clone(),
            component_aspects: self.component_aspects.clone(),
            settings: self.settings.clone(),
            reviewed: self.reviewed.clone(),
        }
    }
}

/// Something in an update that needs the user: a blocking one stops that Component.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Problem {
    /// A placed Unit is gone from the Symbol: delete it first. Blocks.
    PlacedUnitRemoved { unit: String },
    /// The Library Part has no Symbol, so the Symbol cannot be taken. Blocks.
    NoSymbol,
    /// The mix leaves a Pin with no Pad on the chosen Footprint.
    PinWithoutPad { unit: String, number: String },
    /// The mix leaves out print that both the old and the new Part have, because the Model it
    /// is printed on and the rules it follows come from two revisions. Taking `aspect` too
    /// gives them both. Blocks.
    PrintDoesNotFit {
        role: String,
        why: String,
        aspect: Aspect,
    },
    /// The Library's Model has another geometry, so how it looks comes with it: Appearance
    /// alone leaves the Body as it is.
    LookNeedsFootprints { body: Uuid, name: String },
    /// The Component chose a configuration or finish that the updated Model hasn't got. It stays
    /// chosen, and the Model isn't drawn, until somebody chooses again.
    ChoiceGone {
        body: Uuid,
        name: String,
        choice: Choice,
    },
    /// Something the update needs is missing or damaged in the Library. Blocks.
    DependencyLost { what: String },
}

/// What a Component chooses for a Model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Configuration,
    Finish,
}

impl Problem {
    pub fn blocks(&self) -> bool {
        match self {
            Problem::PlacedUnitRemoved { .. }
            | Problem::NoSymbol
            | Problem::PrintDoesNotFit { .. }
            | Problem::DependencyLost { .. } => true,
            Problem::PinWithoutPad { .. }
            | Problem::LookNeedsFootprints { .. }
            | Problem::ChoiceGone { .. } => false,
        }
    }
}

/// What an update changes on one Component.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ComponentUpdate {
    pub component: Uuid,
    pub designator: String,
    /// The Library Part, by UUID.
    pub part: Uuid,
    pub part_name: String,
    /// `library_differs` or `source_missing`; a Source Missing row cannot be updated.
    pub status: LibraryStatus,
    /// For Source Missing: what is missing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The aspects that differ.
    pub differs: Vec<Aspect>,
    /// The aspects the update takes: those asked for that differ.
    pub aspects: Vec<Aspect>,
    /// The differences of the aspects taken: Fields, Symbol, then Footprints.
    pub changes: Vec<PartChange>,
    /// The field grid, when the Fields aspect is taken.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cells: Vec<Cell>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<Problem>,
    /// The mechanical differences to look at, when a native Model comes in the place of a
    /// STEP one. Omitted when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub review: Vec<Mechanical>,
    /// Those of `review` that `reviewed` doesn't name. Omitted when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unreviewed: Vec<Mechanical>,
    /// Whether a Problem or something `unreviewed` stops this Component's update. Omitted
    /// when false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub blocked: bool,
    /// The local Pad and graphics edits of its Locally Edited Footprint on the board that
    /// the update removes, because it changes that Footprint's hash. Omitted when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lost_local_edits: Vec<LocalEdit>,
}

impl ComponentUpdate {
    fn why_blocked(&self) -> String {
        why_blocked(&self.designator, &self.problems, &self.unreviewed)
    }
}

/// `designator`, and which of its `problems` block it or what nobody has looked at, for a
/// refusal.
pub fn why_blocked(designator: &str, problems: &[Problem], unreviewed: &[Mechanical]) -> String {
    let why = problems.iter().filter(|p| p.blocks()).map(|p| match p {
        Problem::PlacedUnitRemoved { unit } => {
            format!("its placed Unit {unit} has no Unit in the new Symbol; delete it first")
        }
        Problem::NoSymbol => "the Library Part has no Symbol".into(),
        Problem::PrintDoesNotFit { role, why, aspect } => format!(
            "its {role} can't be printed without the Library's {} too: {why}",
            aspect.name()
        ),
        Problem::DependencyLost { what } => what.clone(),
        Problem::PinWithoutPad { .. }
        | Problem::LookNeedsFootprints { .. }
        | Problem::ChoiceGone { .. } => String::new(),
    });
    let why: Vec<String> = why.chain(review::why(unreviewed)).collect();
    format!("{designator} ({})", why.join("; "))
}

/// One change that several Components share.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SharedChange {
    pub change: PartChange,
    /// The Components that get it, by Designator in natural order.
    pub components: Vec<Uuid>,
}

/// The Footprints and Appearance changes of `rows`, each once, with who gets it.
pub(crate) fn shared_changes(rows: &[ComponentUpdate]) -> Vec<SharedChange> {
    let mut out: Vec<SharedChange> = Vec::new();
    for row in rows {
        let changes = row.changes.iter();
        for change in changes.filter(|c| c.aspect() >= Aspect::Footprints) {
            match out.iter_mut().find(|s| s.change == *change) {
                Some(shared) => shared.components.push(row.component),
                None => out.push(SharedChange {
                    change: change.clone(),
                    components: vec![row.component],
                }),
            }
        }
    }
    out
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct UpdateResult {
    /// The Components in scope that are not Up to Date, by Designator in natural order.
    pub components: Vec<ComponentUpdate>,
    /// The changes to Footprints and looks, each once with the Components that get it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub shared: Vec<SharedChange>,
    /// The settings used: the saved ones with the parameters over them.
    pub settings: LibraryUpdateSettings,
    /// Pass it to `schematic.component.update_from_library` with the same parameters.
    pub preview_hash: String,
}

pub struct UpdatePreview {
    pub host: UpdateHost,
}

impl Command for UpdatePreview {
    const META: Meta = Meta {
        id: "schematic.component.update_preview",
        title: "Preview Update from Library",
        description: "Shows what Update from Library would change, without changing \
                      anything: per Component its Library Status, the aspects taken (all \
                      four, Full Replace, by default), the Symbol's Units and Pins with \
                      the Nets each Pin leaves or joins, the Footprints with their Pads and \
                      pin map, the field grid (old default, new default, the Component's \
                      value and how each cell starts), what its Models and print look \
                      like, problems, the local Pad edits removed and, where a native \
                      Model comes in the place of a STEP one, the differences to `review`. \
                      `shared` counts who \
                      gets each Footprint and look. See it with `inspection.render` and the \
                      target `update`. Apply it with `schematic.component.update_from_library` \
                      and the returned `preview_hash`.",
        category: "schematic",
        icon: "library_update",
        kind: Kind::Query,
    };
    type Params = UpdateParams;
    type Output = UpdateResult;

    fn run(&self, cx: &mut Context<'_>, p: UpdateParams) -> Result<UpdateResult, CommandError> {
        let mut planned = plan::plan(cx, &p, &self.host)?;
        let preview_hash = planned.hash();
        planned.ask(&p.reviewed)?;
        let components: Vec<_> = planned.plans.into_iter().map(|p| p.report).collect();
        Ok(UpdateResult {
            preview_hash,
            shared: shared_changes(&components),
            settings: planned.settings,
            components,
        })
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct UpdateApplied {
    /// The Components updated, by Designator in natural order.
    pub updated: Vec<Uuid>,
    /// The Components of the preview left as they were: excluded, taking no aspect, or
    /// Source Missing.
    pub not_updated: Vec<Uuid>,
}

pub struct UpdateFromLibrary {
    pub host: UpdateHost,
}

impl Command for UpdateFromLibrary {
    const META: Meta = Meta {
        id: "schematic.component.update_from_library",
        title: "Update from Library",
        description: "Applies the update `schematic.component.update_preview` showed, given \
                      its `preview_hash` and the same parameters; fails with `conflict` when \
                      the result no longer matches. Excluded Components stay as they are, \
                      and cells start as the preview says unless `excluded_cells` or \
                      `updated_cells` override them (Locked cells cannot be). Each taken \
                      aspect replaces that part of the sheet's copy, so a partial update \
                      writes a mixed entry; the Fields aspect moves every default to the \
                      Library's whichever way each cell went. Refused while an included \
                      Component is blocked. Wires never move, and the PCB is not touched: \
                      Sync carries Footprint changes there. The settings used are saved \
                      in the Project.",
        category: "schematic",
        icon: "library_update",
        kind: Kind::Edit,
    };
    type Params = UpdateFromLibraryParams;
    type Output = UpdateApplied;

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: UpdateFromLibraryParams,
    ) -> Result<UpdateApplied, CommandError> {
        let mut planned = plan::plan(cx, &p.scope(), &self.host)?;
        if planned.hash() != p.preview_hash {
            return Err(CommandError::conflict(
                "the update no longer matches the preview; run \
                 schematic.component.update_preview again",
            ));
        }
        planned.ask(&p.reviewed)?;
        let plan::Planned {
            mut plans,
            settings,
            saved,
        } = planned;
        for (i, c) in p.excluded_components.iter().enumerate() {
            if !plans.iter().any(|p| p.report.component == *c) {
                return Err(CommandError::invalid_params(
                    &format!("/excluded_components/{i}"),
                    format!("Component {c} is not in the preview"),
                ));
            }
        }
        for (param, list, action) in [
            ("/excluded_cells", &p.excluded_cells, CellAction::Reject),
            ("/updated_cells", &p.updated_cells, CellAction::Update),
        ] {
            for (i, r) in list.iter().enumerate() {
                let pointer = format!("{param}/{i}");
                let plan = (plans.iter_mut())
                    .find(|p| p.report.component == r.component)
                    .ok_or_else(|| {
                        CommandError::invalid_params(
                            &pointer,
                            format!("Component {} is not in the preview", r.component),
                        )
                    })?;
                plan.override_cell(&pointer, &r.cell, action)?;
            }
        }
        let applied: Vec<&plan::Plan> = (plans.iter())
            .filter(|plan| plan.applies())
            .filter(|plan| !p.excluded_components.contains(&plan.report.component))
            .collect();
        let blocked: Vec<String> = (applied.iter())
            .filter(|p| p.report.blocked)
            .map(|p| p.report.why_blocked())
            .collect();
        if !blocked.is_empty() {
            return Err(CommandError::rejected(format!(
                "nothing was updated, because of {}; exclude it, or change what it takes, \
                 and preview again",
                blocked.join(", and ")
            )));
        }
        let updated = apply_plans(cx, &applied, &settings)?;
        if p.settings.is_some() && saved.as_ref() != Some(&settings) {
            let mut props = cx.project()?.props().clone();
            props.library_update = Some(settings);
            cx.tx()?.replace(Object::Project(props))?;
        }
        let not_updated = (plans.iter())
            .map(|p| p.report.component)
            .filter(|c| !updated.contains(c))
            .collect();
        Ok(UpdateApplied {
            updated,
            not_updated,
        })
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResetSettingsParams {}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SettingsReset {
    /// The settings in force now: the defaults.
    pub settings: LibraryUpdateSettings,
}

pub struct ResetUpdateSettings;

impl Command for ResetUpdateSettings {
    const META: Meta = Meta {
        id: "schematic.component.update_settings.reset",
        title: "Reset Update from Library Settings",
        description: "Forgets the Update from Library settings saved with the Project, so \
                      the next update starts from the defaults (Project Settings › \
                      Schematic › Update from Library, Reset).",
        category: "schematic",
        icon: "library_update",
        kind: Kind::Edit,
    };
    type Params = ResetSettingsParams;
    type Output = SettingsReset;

    fn run(
        &self,
        cx: &mut Context<'_>,
        _: ResetSettingsParams,
    ) -> Result<SettingsReset, CommandError> {
        let mut props = cx.project()?.props().clone();
        if props.library_update.take().is_some() {
            cx.tx()?.replace(Object::Project(props))?;
        }
        Ok(SettingsReset {
            settings: LibraryUpdateSettings::default(),
        })
    }
}

/// Points each plan's Units at its new content, and removes the entries and copies no
/// Unit uses any more. Returns the Components changed.
fn apply_plans(
    cx: &mut Context<'_>,
    plans: &[&plan::Plan],
    settings: &LibraryUpdateSettings,
) -> Result<Vec<Uuid>, CommandError> {
    let mut vacated = BTreeSet::new();
    let mut changed = Vec::with_capacity(plans.len());
    for plan in plans {
        for (sheet, unit) in &plan.units {
            let entry = ensure_entry(cx, *sheet, plan.content())?;
            let after = plan.updated_unit(unit, entry, settings);
            cx.tx()?
                .replace(Object::Unit(InDocument::new(*sheet, after)))?;
            vacated.insert((*sheet, unit.part));
        }
        changed.push(plan.report.component);
    }
    for (sheet, entry) in vacated {
        remove_if_unused(cx, sheet, entry)?;
    }
    Ok(changed)
}

/// Removes the part-table entry `entry` from `sheet` when no Unit uses it any more, and
/// then each of its Footprint copies no other entry lists.
fn remove_if_unused(cx: &mut Context<'_>, sheet: Uuid, entry: Uuid) -> Result<(), CommandError> {
    let body = crate::sheet(cx.project()?, sheet)?;
    if body.units().any(|u| u.part == entry) {
        return Ok(());
    }
    let Some(old) = body.part(entry) else {
        return Ok(());
    };
    let copies: Vec<Uuid> = old
        .footprints
        .iter()
        .copied()
        .filter(|c| {
            !body
                .parts()
                .any(|e| e.uuid != entry && e.footprints.contains(c))
        })
        .collect();
    let tx = cx.tx()?;
    tx.remove(entry)?;
    for copy in copies {
        tx.remove(copy)?;
    }
    Ok(())
}
