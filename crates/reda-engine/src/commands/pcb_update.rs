//! Update from Library on the board: `pcb.footprint.update_preview` and
//! `pcb.footprint.update_from_library`.
//!
//! A Mechanical Part placed straight onto the PCB holds only a Footprint copy and its
//! instance's fields, with no link to its Part. So these compare that copy with the Library
//! Footprint of the same UUID by hash, and an update swaps the copy in place: position,
//! rotation, side, lock and Designator text placement stay, and fields aren't touched.
//! They take the aspects Footprints and Appearance, by the rules of the sheet's update:
//! when only the looks change,
//! local edits stay. What the Part prints is updated too, from the Part its record names.
//! Instances with a Component update through the schematic and Sync.

use std::collections::BTreeMap;

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Fingerprint, Kind, Meta, Registry,
    Unavailable,
};
use reda_model::local_edit::LocalEdit;
use reda_model::look::{Likeness, other_look, same_layout, with_look_of};
use reda_model::{
    Fields, Footprint, FootprintCopy, FootprintInstance, InDocument, ModelHash, Object, PadNet,
    Part, PcbDocument, Uuid,
};
use reda_schematic::{
    Aspect, Held, LibraryStatus, Mechanical, Mixed, PartChange, Problem, Reviewed, Side, Sides,
    check_reviewed, footprint_change, gone_choices, look_changes, mix, natural_cmp,
    needs_footprints, print_problems, to_review, unreviewed, why_blocked,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::local_edits::{keep_edits, needs_pcb, pcb, prune_copies};
use crate::library::footprint_version;
use crate::library_update::{self, HOST};
use crate::sync::{base_of, lost_local_edits_of};

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(FootprintUpdatePreview);
    registry.add(FootprintUpdateFromLibrary);
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FootprintUpdateParams {
    /// The Footprint instances to update, by UUID: Mechanical Parts placed on the PCB, with
    /// no Component. Every such instance by default.
    pub footprints: Option<Vec<Uuid>>,
    /// What each takes: `footprints` (its layout and the geometry of its Models) and
    /// `appearance` (how they look); both by default.
    pub aspects: Option<Vec<Aspect>>,
    /// Instances that take another Part of a Library, whole, whatever `aspects` says.
    #[serde(default)]
    pub replace: Vec<BoardReplace>,
    /// What was looked at of each instance whose STEP Model gives way to a native one: the
    /// kinds in its `review`. Until all are named it is blocked.
    #[serde(default)]
    pub reviewed: Vec<Reviewed>,
}

/// Another Mechanical Part for a Footprint on the board alone. Its fields take the values
/// the new Part has, and keep what it doesn't have. Pads keep their Nets by number.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BoardReplace {
    /// The Footprint instance.
    pub of: Uuid,
    /// The new Part, by UUID.
    pub part: Uuid,
    /// One of the Part's Footprints, by UUID; its first by default.
    #[serde(default)]
    pub footprint: Option<Uuid>,
}

/// What an update changes on one placed Footprint.
#[derive(Debug, Serialize, JsonSchema)]
pub struct FootprintUpdateRow {
    /// The Footprint instance.
    pub instance: Uuid,
    pub designator: String,
    /// The Library Footprint, by UUID, and its name in the board's copy.
    pub footprint: Uuid,
    pub name: String,
    /// `library_differs`, or `source_missing`, which cannot be updated.
    pub status: LibraryStatus,
    /// For Source Missing: what is missing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The aspects that differ.
    pub differs: Vec<Aspect>,
    /// The aspects the update takes: those asked for that differ.
    pub aspects: Vec<Aspect>,
    /// The differences of the aspects taken: the Pads and Bodies of the Footprint, then how
    /// its Models and print look.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<PartChange>,
    /// The local Pad and graphics edits of this Locally Edited Footprint that the update
    /// removes, each with its Pad, property and values. Omitted when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lost_local_edits: Vec<LocalEdit>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<Problem>,
    /// The mechanical differences to look at, when a native Model comes in the place of a
    /// STEP one. Omitted when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub review: Vec<Mechanical>,
    /// Those of `review` that `reviewed` doesn't name. Omitted when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unreviewed: Vec<Mechanical>,
    /// Whether a Problem or something `unreviewed` stops its update. Omitted when false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub blocked: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FootprintUpdateResult {
    /// The instances in scope that are not Up to Date, by Designator in natural order.
    pub footprints: Vec<FootprintUpdateRow>,
    /// Pass it to `pcb.footprint.update_from_library` with the same `footprints`.
    pub preview_hash: String,
}

/// One instance's update: its row, and what it gets.
struct Planned {
    row: FootprintUpdateRow,
    /// `None` for one that stays as it is.
    after: Option<After>,
    /// A digest of what it was worked out from.
    bound: String,
}

/// What an instance gets.
struct After {
    /// The base copy: the Library's, or a mix with the board's.
    copy: Mixed,
    /// The digest of the record of what its Part prints.
    look: Option<ModelHash>,
    /// Whether the layout is as before, so the Pads and local edits stay.
    same_layout: bool,
    /// The fields and type of another Part.
    part: Option<Box<Part>>,
}

/// The Part that takes the place of `instance`'s, and its Footprint.
fn other_part(
    cx: &Context<'_>,
    instance: &FootprintInstance,
    with: &BoardReplace,
) -> Result<(Mixed, Part), CommandError> {
    let part = cx.library_part(with.part)?;
    if part.part.component_type != instance.component_type {
        return Err(CommandError::rejected(format!(
            "{} is a {} Part, and {} is a {} one",
            part.part.name,
            part.part.component_type.name(),
            instance.designator,
            instance.component_type.name(),
        )));
    }
    let mut copies = part.footprints.iter();
    let copy = copies.find(|c| with.footprint.is_none_or(|f| c.footprint.uuid == f));
    let copy = copy.ok_or_else(|| {
        CommandError::rejected(format!("{} has no such Footprint", part.part.name))
    })?;
    Ok(((copy.hash.clone(), copy.footprint.clone()), part.part))
}

/// The Library's version of `copy`, which `instance` has, with the record of what its Part
/// prints.
fn library_side(
    cx: &Context<'_>,
    instance: &FootprintInstance,
    copy: &Footprint,
) -> Result<(Mixed, Option<ModelHash>), CommandError> {
    let placed = (copy, &instance.appearance, &instance.fields);
    let found = footprint_version(cx, copy.uuid, Some(placed))?;
    Ok(((found.copy.hash, found.copy.footprint), found.look))
}

fn plan(cx: &Context<'_>, p: &FootprintUpdateParams) -> Result<Vec<Planned>, CommandError> {
    let pcb = pcb(cx)?;
    if let Some(i) = (p.aspects.iter().flatten())
        .position(|a| !matches!(a, Aspect::Footprints | Aspect::Appearance))
    {
        return Err(CommandError::invalid_params(
            &format!("/aspects/{i}"),
            "a Footprint on the board alone takes `footprints` and `appearance`",
        ));
    }
    let mut instances: Vec<&FootprintInstance> = match &p.footprints {
        None => pcb.footprints().filter(|i| i.component.is_none()).collect(),
        Some(uuids) => {
            let mut chosen = Vec::with_capacity(uuids.len());
            for (i, uuid) in uuids.iter().enumerate() {
                let instance = pcb.footprint(*uuid).ok_or_else(|| {
                    CommandError::invalid_params(
                        &format!("/footprints/{i}"),
                        format!("the PCB has no Footprint instance {uuid}"),
                    )
                })?;
                if instance.component.is_some() {
                    return Err(CommandError::rejected(format!(
                        "{} has a Component: update it from the schematic \
                         (schematic.component.update_preview), then Sync",
                        instance.designator
                    )));
                }
                if !chosen.iter().any(|c: &&FootprintInstance| c.uuid == *uuid) {
                    chosen.push(instance);
                }
            }
            chosen
        }
    };
    instances.sort_by(|a, b| natural_cmp(&a.designator, &b.designator).then(a.uuid.cmp(&b.uuid)));
    let mut with = BTreeMap::new();
    for (i, replace) in p.replace.iter().enumerate() {
        if !instances.iter().any(|instance| instance.uuid == replace.of) {
            return Err(CommandError::invalid_params(
                &format!("/replace/{i}/of"),
                format!("{} is not one of the Footprints asked for", replace.of),
            ));
        }
        if with.insert(replace.of, replace).is_some() {
            return Err(CommandError::invalid_params(
                &format!("/replace/{i}/of"),
                format!("{} is there twice", replace.of),
            ));
        }
    }
    let mut out = vec![];
    for instance in instances {
        let with = with.get(&instance.uuid).copied();
        out.extend(plan_one(cx, pcb, instance, p.aspects.as_deref(), with)?);
    }
    Ok(out)
}

/// The update of one instance; `None` for one that is Up to Date.
fn plan_one(
    cx: &Context<'_>,
    pcb: &PcbDocument,
    instance: &FootprintInstance,
    asked: Option<&[Aspect]>,
    with: Option<&BoardReplace>,
) -> Result<Option<Planned>, CommandError> {
    let copy = pcb
        .footprint_copy(instance.footprint)
        .ok_or_else(|| CommandError::internal("a Footprint instance's copy is gone"))?;
    let from = base_of(pcb, copy);
    let mut row = FootprintUpdateRow {
        instance: instance.uuid,
        designator: instance.designator.clone(),
        footprint: copy.footprint.uuid,
        name: copy.footprint.name.clone(),
        status: LibraryStatus::LibraryDiffers,
        reason: None,
        differs: vec![],
        aspects: vec![],
        changes: vec![],
        lost_local_edits: vec![],
        problems: vec![],
        review: vec![],
        unreviewed: vec![],
        blocked: false,
    };
    let asked = asked.filter(|_| with.is_none());
    let mut part = None;
    let found = match with {
        None => library_side(cx, instance, &copy.footprint),
        Some(with) => {
            let (copy, other) = other_part(cx, instance, with)?;
            let look = other.appearance.clone();
            part = Some(Box::new(other));
            Ok((copy, look))
        }
    };
    let (new, new_look) = match found {
        Ok(found) => found,
        Err(e) => {
            row.status = LibraryStatus::SourceMissing;
            row.reason = Some(e.message);
            return Ok(Some(Planned {
                row,
                after: None,
                bound: String::new(),
            }));
        }
    };
    let old = (from.hash.clone(), from.footprint.clone());
    let old_look = instance.appearance.part.as_ref();
    // As the hash tells it: a Footprint equal to the Library's differs in nothing.
    if !same_layout(&old.1, &new.1, cx) {
        row.differs.push(Aspect::Footprints);
    }
    if other_look(&old.1, &new.1, cx) || !cx.same_print(old_look, new_look.as_ref()) {
        row.differs.push(Aspect::Appearance);
    }
    if row.differs.is_empty() && part.is_none() {
        return Ok(None);
    }
    let wants = |a: &Aspect| asked.is_none_or(|asked| asked.contains(a));
    row.aspects = row.differs.iter().copied().filter(wants).collect();
    let mixed = mix(&old, &new, &row.aspects, cx, &HOST)?;
    let look = match row.aspects.contains(&Aspect::Appearance) {
        true => new_look.clone(),
        false => old_look.cloned(),
    };
    let held = |look, footprint| Held {
        look,
        footprints: vec![footprint],
    };
    let was = held(old_look, &old.1);
    let now = held(new_look.as_ref(), &new.1);
    let will = held(look.as_ref(), &mixed.1);

    let relaid = !same_layout(&old.1, &mixed.1, cx);
    if relaid {
        row.changes.push(footprint_change(&old.1, &mixed.1, cx));
        row.lost_local_edits = lost_local_edits_of(pcb, copy);
    }
    look_changes(&was, &will, cx, &mut row.changes);

    let lost = library_update::missing(cx, &was, &will);
    (row.problems).extend(
        lost.into_iter()
            .map(|what| Problem::DependencyLost { what }),
    );
    if let ([one], [_, _]) = (&row.aspects[..], &row.differs[..])
        && row.problems.is_empty()
    {
        let other = match one {
            Aspect::Footprints => Aspect::Appearance,
            _ => Aspect::Footprints,
        };
        let sides = [&was, &now, &will];
        let found = print_problems(cx, &HOST, sides, &instance.fields, other)?;
        row.problems.extend(found);
    }
    if wants(&Aspect::Appearance) && !wants(&Aspect::Footprints) {
        row.problems.extend(needs_footprints(&old.1, &new.1, cx));
    }
    let gone = gone_choices(cx, &instance.appearance, &[&old.1], &[&mixed.1]);
    row.problems.extend(gone);
    row.review = to_review(cx, &old.1, &mixed.1, &row.lost_local_edits);
    row.blocked = row.problems.iter().any(Problem::blocks);

    let mut bound = Fingerprint::new();
    bound.add(&copy.hash).add(&old.0).add(&new.0).add(&mixed.0);
    bound.add(&instance.appearance).add(&new_look);
    bound.add(&part.as_ref().map(|p| (p.uuid, &p.fields)));
    let after = (!row.aspects.is_empty() || part.is_some()).then_some(After {
        copy: mixed,
        look,
        same_layout: !relaid,
        part,
    });
    Ok(Some(Planned {
        row,
        after,
        bound: bound.finish(),
    }))
}

/// How `instance` is on the board now.
pub(crate) fn placed_side(pcb: &PcbDocument, instance: &FootprintInstance) -> Side {
    let copy = pcb.footprint_copy(instance.footprint);
    Side {
        designator: instance.designator.clone(),
        footprint: copy.map(|c| c.footprint.clone()),
        appearance: instance.appearance.clone(),
        fields: instance.fields.clone(),
    }
}

/// How `instance` is on the board now, and as an update that takes `aspects` leaves it.
pub(crate) fn sides(
    cx: &Context<'_>,
    instance: &FootprintInstance,
    aspects: Option<&[Aspect]>,
    with: Option<&BoardReplace>,
) -> Result<Sides, CommandError> {
    let pcb = pcb(cx)?;
    let before = placed_side(pcb, instance);
    let mut after = before.clone();
    let planned = plan_one(cx, pcb, instance, aspects, with)?;
    let (row, new) = match planned {
        Some(planned) => (Some(planned.row), planned.after),
        None => (None, None),
    };
    if let (Some(new), Some(own)) = (new, &before.footprint) {
        after.appearance.part = new.look;
        after.appearance.keep_on([&new.copy.1]);
        if let Some(part) = &new.part {
            take_fields(&mut after.fields, part);
        }
        after.footprint = Some(match new.same_layout {
            true => with_look_of(own, &new.copy.1, cx),
            false => new.copy.1,
        });
    }
    let (review, problems, lost_local_edits) = row
        .map(|r| (r.review, r.problems, r.lost_local_edits))
        .unwrap_or_default();
    Ok(Sides {
        before,
        after,
        review,
        problems,
        lost_local_edits,
    })
}

/// Takes note of what `reviewed` leaves to look at, which blocks a row. Not part of the
/// hash, so what is looked at in a preview can be applied with its hash.
fn ask(plans: &mut [Planned], reviewed: &[Reviewed]) -> Result<(), CommandError> {
    let there: Vec<Uuid> = plans.iter().map(|p| p.row.instance).collect();
    check_reviewed(reviewed, &there)?;
    for Planned { row, .. } in plans {
        row.unreviewed = unreviewed(row.instance, &row.review, reviewed);
        row.blocked |= !row.unreviewed.is_empty();
    }
    Ok(())
}

/// Gives `fields` what `part` says. What it says nothing of stays.
fn take_fields(fields: &mut Fields, part: &Part) {
    let custom = part.fields.custom.iter().map(|f| f.name.as_str());
    for name in Fields::BUILT_IN.into_iter().chain(custom) {
        let value = part.fields.get(name);
        if !value.is_empty() {
            fields.set(name, value);
        }
    }
}

fn preview_hash(plans: &[Planned]) -> String {
    let mut f = Fingerprint::new();
    for plan in plans {
        f.add(&plan.row).add(&plan.bound);
    }
    f.finish()
}

pub struct FootprintUpdatePreview;

impl Command for FootprintUpdatePreview {
    const META: Meta = Meta {
        id: "pcb.footprint.update_preview",
        title: "Preview Update from Library",
        description: "Shows what PCB › Update from Library would change, without changing \
                      anything: each Mechanical Part placed straight onto the board (no \
                      Component) whose Footprint copy differs by hash from the Library \
                      Footprint with its UUID, with the Pads added, removed, moved or \
                      resized, its Bodies, how its Models and print look, and the local \
                      edits the update removes. `aspects` takes `footprints`, `appearance` or \
                      both; `replace` gives an instance another Mechanical Part. Where a \
                      native Model comes in the place of a STEP one `review` lists the \
                      differences to look at, and until `reviewed` names them it is \
                      blocked. With `appearance` alone every local edit stays. See it with \
                      `inspection.render` and the target `update`. A Footprint no \
                      registered Library holds is `source_missing`. Instances with a \
                      Component update through `schematic.component.update_preview` and \
                      Sync. Apply it with `pcb.footprint.update_from_library`.",
        category: "pcb",
        icon: "library_update",
        kind: Kind::Query,
    };
    type Params = FootprintUpdateParams;
    type Output = FootprintUpdateResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: FootprintUpdateParams,
    ) -> Result<FootprintUpdateResult, CommandError> {
        let mut plans = plan(cx, &p)?;
        let preview_hash = preview_hash(&plans);
        ask(&mut plans, &p.reviewed)?;
        Ok(FootprintUpdateResult {
            preview_hash,
            footprints: plans.into_iter().map(|p| p.row).collect(),
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FootprintUpdateFromLibraryParams {
    /// The `preview_hash` of the `pcb.footprint.update_preview` this applies.
    pub preview_hash: String,
    /// As for the preview.
    pub footprints: Option<Vec<Uuid>>,
    /// As for the preview.
    pub aspects: Option<Vec<Aspect>>,
    /// As for the preview.
    #[serde(default)]
    pub replace: Vec<BoardReplace>,
    /// As for the preview, whose `preview_hash` is the same with and without it.
    #[serde(default)]
    pub reviewed: Vec<Reviewed>,
    /// Instances of the preview left as they are.
    #[serde(default)]
    pub excluded: Vec<Uuid>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FootprintUpdateApplied {
    /// The instances updated, by Designator in natural order.
    pub updated: Vec<Uuid>,
    /// The instances of the preview left as they were: excluded or Source Missing.
    pub not_updated: Vec<Uuid>,
}

pub struct FootprintUpdateFromLibrary;

impl Command for FootprintUpdateFromLibrary {
    const META: Meta = Meta {
        id: "pcb.footprint.update_from_library",
        title: "Update from Library",
        description: "Applies the update `pcb.footprint.update_preview` showed, given its \
                      `preview_hash` and the same `footprints`; fails with `conflict` when \
                      the result no longer matches. Each Footprint takes the Library's copy \
                      in place, keeping position, rotation, side, lock, Designator text \
                      placement and Pad Nets; its fields aren't touched, and local Pad edits \
                      go unless the layout is the same. Refused while an included one is \
                      blocked. `excluded` instances and Source Missing ones stay as they are.",
        category: "pcb",
        icon: "library_update",
        kind: Kind::Edit,
    };
    type Params = FootprintUpdateFromLibraryParams;
    type Output = FootprintUpdateApplied;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: FootprintUpdateFromLibraryParams,
    ) -> Result<FootprintUpdateApplied, CommandError> {
        let mut plans = plan(
            cx,
            &FootprintUpdateParams {
                footprints: p.footprints.clone(),
                aspects: p.aspects.clone(),
                replace: p.replace.clone(),
                reviewed: Vec::new(),
            },
        )?;
        if preview_hash(&plans) != p.preview_hash {
            return Err(CommandError::conflict(
                "the update no longer matches the preview; run pcb.footprint.update_preview \
                 again",
            ));
        }
        ask(&mut plans, &p.reviewed)?;
        for (i, uuid) in p.excluded.iter().enumerate() {
            if !plans.iter().any(|plan| plan.row.instance == *uuid) {
                return Err(CommandError::invalid_params(
                    &format!("/excluded/{i}"),
                    format!("Footprint instance {uuid} is not in the preview"),
                ));
            }
        }
        let blocked: Vec<String> = (plans.iter())
            .filter(|plan| plan.row.blocked && plan.after.is_some())
            .filter(|plan| !p.excluded.contains(&plan.row.instance))
            .map(|plan| {
                let row = &plan.row;
                why_blocked(&row.designator, &row.problems, &row.unreviewed)
            })
            .collect();
        if !blocked.is_empty() {
            return Err(CommandError::rejected(format!(
                "nothing was updated, because of {}; exclude it, or change what it takes, \
                 and preview again",
                blocked.join(", and ")
            )));
        }
        let (mut updated, mut not_updated) = (vec![], vec![]);
        for plan in plans {
            let after = (plan.after).filter(|_| !p.excluded.contains(&plan.row.instance));
            match after {
                None => not_updated.push(plan.row.instance),
                Some(after) => {
                    carry_out(cx, plan.row.instance, after)?;
                    updated.push(plan.row.instance);
                }
            }
        }
        prune_copies(cx)?;
        Ok(FootprintUpdateApplied {
            updated,
            not_updated,
        })
    }
}

/// Gives the instance `uuid` what was planned for it.
fn carry_out(cx: &mut Context<'_>, uuid: Uuid, after: After) -> Result<(), CommandError> {
    let board = pcb(cx)?;
    let doc = board.uuid;
    let mut instance = board.footprint(uuid).expect("a planned instance").clone();
    let old = board
        .footprint_copy(instance.footprint)
        .expect("a planned copy")
        .footprint
        .clone();
    let (hash, footprint) = after.copy;
    if let Some(part) = &after.part {
        take_fields(&mut instance.fields, part);
    }
    let copy = match board.footprint_copy_for(footprint.uuid, &hash) {
        Some(copy) => copy.clone(),
        None => {
            let copy = FootprintCopy {
                uuid: cx.new_id(),
                hash,
                edited_from: None,
                footprint,
            };
            cx.tx()?
                .insert(Object::FootprintCopy(InDocument::new(doc, copy.clone())))?;
            copy
        }
    };
    instance.appearance.part = after.look;
    instance.appearance.keep_on([&copy.footprint]);
    if after.same_layout {
        // The Pads stay, with their Nets, and so do the local edits.
        instance.footprint = keep_edits(cx, instance.footprint, copy)?.uuid;
    } else {
        reda_pcb::placed::remap_text_overrides(&mut instance, &old, &copy.footprint);
        let mut pads: Vec<PadNet> = (copy.footprint.pads.iter())
            .map(|pad| {
                // A Pad the new version keeps keeps its Net and in-package values. Another
                // Part's Pads take the Net of the one with their number.
                let own = instance.pad_entry(pad.uuid).copied();
                let numbered = || {
                    let mut pads = old
                        .pads
                        .iter()
                        .filter(|p| old.uuid != copy.footprint.uuid && p.number == pad.number);
                    instance.pad_entry(pads.next()?.uuid)?.net
                };
                own.unwrap_or_else(|| PadNet::new(pad.uuid, numbered()))
            })
            .collect();
        pads.sort_by_key(|p| p.pad);
        instance.footprint = copy.uuid;
        instance.pads = pads;
    }
    cx.tx()?
        .replace(Object::FootprintInstance(InDocument::new(doc, instance)))?;
    Ok(())
}
