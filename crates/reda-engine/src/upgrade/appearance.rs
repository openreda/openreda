//! Native Models for what stands on a STEP Model:
//! what the registered Libraries offer
//! for each such Component or Footprint on the board alone, what speaks for it, and how it
//! differs, one kind at a time. Nothing is chosen here. Taking one goes through the guarded
//! Edits that an ordinary update and Replace Part use.

use std::collections::BTreeMap;

use reda_command::{CommandError, Context, PartCopy};
use reda_library::{LibraryIndex, same_code};
use reda_model::local_edit::LocalEdit;
use reda_model::{Body, ComponentType, Fields, Footprint, FootprintInstance, ModelHash, Uuid};
use reda_schematic::{
    Aspect, Held, Mechanical, PartChange, Problem, ReplaceParams, Side, Sides, UpdateParams,
    footprint_change, has_native, has_step, look_changes, natural_cmp, replaced, updated,
};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::commands::contacts::check as check_contacts;
use crate::commands::local_edits::pcb;
use crate::commands::pcb_update::{self, BoardReplace};
use crate::library::{footprint_hash, footprint_version, same_mpn, scan_registered};
use crate::library_update::HOST;

/// The STEP Models of a Project and what could stand in their places.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AppearancePlan {
    /// By Designator in natural order.
    pub placements: Vec<StepPlacement>,
}

/// One Component, or one Footprint on the board alone, that shows a STEP Model.
#[derive(Debug, Serialize, JsonSchema)]
pub struct StepPlacement {
    /// The Component, or the Footprint instance of one on the board alone.
    pub of: Uuid,
    pub designator: String,
    /// Whether it has a Component: its sheet changes then, and the board with Sync.
    pub linked: bool,
    pub manufacturer: String,
    pub mpn: String,
    pub footprint: Uuid,
    pub footprint_name: String,
    /// The digest of the Footprint as it is placed, with its Bodies and local edits.
    pub footprint_hash: String,
    pub models: Vec<StepFile>,
    pub measured: Option<Measured>,
    /// What the registered Libraries offer, the best founded first. None is chosen.
    pub candidates: Vec<Candidate>,
}

/// A STEP Model as it is placed.
#[derive(Debug, Serialize, JsonSchema)]
pub struct StepFile {
    pub file_name: String,
    /// The hash of its content.
    pub model: ModelHash,
}

/// A Part with a native Model that could take its place.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Candidate {
    pub part: Uuid,
    pub part_name: String,
    pub library: String,
    pub footprint: Uuid,
    pub footprint_name: String,
    /// What speaks for it and against it. An order code alone proves no shape.
    pub evidence: Vec<Evidence>,
    /// What has to be looked at before it can be taken, each by itself: name them in
    /// `reviewed`.
    pub review: Vec<Mechanical>,
    pub measured: Option<Measured>,
    /// The contacts of the native Models. A STEP file records none to compare them with.
    pub contacts: Contacts,
    /// The Named configurations of the native Models, by name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub configurations: Vec<String>,
    /// How the Footprint differs. Pads of another Footprint are compared by number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<PartChange>,
    /// How it looks otherwise: its print, among others.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub looks: Vec<PartChange>,
    /// The edits made on the board that go.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lost_local_edits: Vec<LocalEdit>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<Problem>,
    /// The Edit that takes it. Give its preview `params` for the `preview_hash`, then the
    /// Edit the same with that hash and `reviewed`.
    pub command: &'static str,
    pub params: Value,
}

/// What is known of a candidate beside its shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    /// It is the Library's own version of the Part that is placed.
    SamePart,
    /// The manufacturer and the order code are the same.
    SameOrderCode,
    /// The order code is the same, and one of the two names no manufacturer.
    MpnAlone,
    /// The order code is the same, and the manufacturers are two.
    OtherManufacturer,
}

/// The box round the Models on their Footprint, in nm: x and y on the board, z from its
/// surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Measured {
    pub min: [i64; 3],
    pub max: [i64; 3],
}

/// How the contacts of native Models fit the Pads they are linked to, on their Footprint as
/// the Library has it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Contacts {
    pub count: usize,
    /// The contacts that don't fit.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub faults: Vec<UnfitContact>,
    /// The numbers of the Pads that no contact is linked to.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bare: Vec<String>,
}

/// A contact by its number, and what is wrong with it by the codes of
/// `library.footprint.body.contacts`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct UnfitContact {
    pub number: String,
    pub codes: Vec<&'static str>,
}

/// What `components` and `footprints` (instances on the board alone) have for STEP Models,
/// or everything in the Project when neither is given.
pub fn plan(
    cx: &mut Context<'_>,
    components: Option<&[Uuid]>,
    footprints: Option<&[Uuid]>,
) -> Result<AppearancePlan, CommandError> {
    let index = scan_registered(cx.session()?);
    let cx = &*cx;
    let all = components.is_none() && footprints.is_none();
    let mut out = Vec::new();
    for placed in linked(cx)? {
        if all || components.is_some_and(|list| list.contains(&placed.of)) {
            out.extend(placement(cx, &index, placed)?);
        }
    }
    let pcb = cx.project()?.pcb();
    for instance in pcb.into_iter().flat_map(|pcb| pcb.footprints()) {
        let asked = footprints.is_some_and(|list| list.contains(&instance.uuid));
        if instance.component.is_none() && (all || asked) {
            out.extend(placement(cx, &index, alone(cx, instance)?)?);
        }
    }
    check(components, &out, "/components", true, cx)?;
    check(footprints, &out, "/footprints", false, cx)?;
    out.sort_by(|a, b| natural_cmp(&a.designator, &b.designator).then(a.of.cmp(&b.of)));
    Ok(AppearancePlan { placements: out })
}

/// Refuses an asked UUID that is nothing of its kind. One without a STEP Model is only left
/// out.
fn check(
    asked: Option<&[Uuid]>,
    out: &[StepPlacement],
    pointer: &str,
    linked: bool,
    cx: &Context<'_>,
) -> Result<(), CommandError> {
    let project = cx.project()?;
    let there = |uuid: Uuid| match linked {
        true => (project.documents())
            .filter_map(|d| project.schematic_sheet(d.uuid))
            .any(|sheet| sheet.units().any(|u| u.component.uuid == uuid)),
        false => (project.pcb().and_then(|pcb| pcb.footprint(uuid)))
            .is_some_and(|i| i.component.is_none()),
    };
    for (i, uuid) in asked.into_iter().flatten().enumerate() {
        if !out.iter().any(|p| p.of == *uuid) && !there(*uuid) {
            return Err(CommandError::invalid_params(
                &format!("{pointer}/{i}"),
                match linked {
                    true => format!("no Component has UUID {uuid}"),
                    false => format!("no Footprint {uuid} is on the board alone"),
                },
            ));
        }
    }
    Ok(())
}

/// Something placed, as far as this looks at it.
struct Placed {
    of: Uuid,
    linked: bool,
    /// The Part it was placed from, where that is known.
    part: Option<Uuid>,
    component_type: ComponentType,
    now: Side,
}

/// Every Component on a sheet with a Footprint, once.
fn linked(cx: &Context<'_>) -> Result<Vec<Placed>, CommandError> {
    let project = cx.project()?;
    let mut out: BTreeMap<Uuid, Placed> = BTreeMap::new();
    let sheets = project
        .documents()
        .filter_map(|d| project.schematic_sheet(d.uuid));
    for sheet in sheets {
        for unit in sheet.units() {
            let of = unit.component.uuid;
            let Some(entry) = sheet.part(unit.part).filter(|_| !out.contains_key(&of)) else {
                continue;
            };
            let copies = entry.footprints.iter().filter_map(|c| sheet.footprint(*c));
            let mut copies = copies.map(|c| &c.footprint);
            let footprint = copies.find(|f| Some(f.uuid) == unit.footprint).cloned();
            let mut appearance = unit.appearance.clone();
            appearance.part.clone_from(&entry.part.appearance);
            out.insert(
                of,
                Placed {
                    of,
                    linked: true,
                    part: Some(entry.part.uuid),
                    component_type: entry.part.component_type,
                    now: Side {
                        designator: unit.designator.clone(),
                        footprint,
                        appearance,
                        fields: unit.fields.clone(),
                    },
                },
            );
        }
    }
    Ok(out.into_values().collect())
}

fn alone(cx: &Context<'_>, instance: &FootprintInstance) -> Result<Placed, CommandError> {
    let pcb = pcb(cx)?;
    Ok(Placed {
        of: instance.uuid,
        linked: false,
        part: None,
        component_type: instance.component_type,
        now: pcb_update::placed_side(pcb, instance),
    })
}

/// What `placed` has and is offered; `None` when it shows no STEP Model.
fn placement(
    cx: &Context<'_>,
    index: &LibraryIndex,
    placed: Placed,
) -> Result<Option<StepPlacement>, CommandError> {
    let Some(footprint) = placed.now.footprint.as_ref().filter(|f| has_step(f)) else {
        return Ok(None);
    };
    let mut candidates = Vec::new();
    // The Library's own version of what is placed.
    let (own, own_part) = match placed.linked {
        true => {
            let part = placed.part.and_then(|part| cx.library_part(part).ok());
            let native =
                part.is_some_and(|part| part.footprints.iter().any(|f| has_native(&f.footprint)));
            (native, placed.part)
        }
        false => {
            let now = (footprint, &placed.now.appearance, &placed.now.fields);
            match footprint_version(cx, footprint.uuid, Some(now)) {
                Ok(found) => (has_native(&found.copy.footprint), found.part),
                Err(_) => (false, None),
            }
        }
    };
    if own {
        candidates.extend(update(cx, index, &placed, footprint)?);
    }
    let (mpn, manufacturer) = (&placed.now.fields.mpn, &placed.now.fields.manufacturer);
    for part in same_mpn(index, mpn, Some(placed.component_type)) {
        if Some(part) == own_part && own {
            continue;
        }
        // A Part that can't be read is no offer.
        let Ok(part) = cx.library_part(part) else {
            continue;
        };
        if placed.linked && part.symbol.is_none() {
            continue;
        }
        let evidence = evidence(manufacturer, &part.part.fields);
        for copy in part.footprints.iter().filter(|c| has_native(&c.footprint)) {
            candidates.push(replace(
                cx,
                index,
                &placed,
                (&part, copy.footprint.uuid, evidence),
            )?);
        }
    }
    candidates.sort_by(|a, b| {
        (&a.evidence, &a.part_name, a.part).cmp(&(&b.evidence, &b.part_name, b.part))
    });
    let steps = footprint.bodies.iter().filter_map(|body| match body {
        Body::Model(m) if m.native.is_none() => Some(StepFile {
            file_name: m.file_name.clone(),
            model: m.model.clone(),
        }),
        _ => None,
    });
    Ok(Some(StepPlacement {
        of: placed.of,
        designator: placed.now.designator.clone(),
        linked: placed.linked,
        manufacturer: manufacturer.clone(),
        mpn: mpn.clone(),
        footprint: footprint.uuid,
        footprint_name: footprint.name.clone(),
        footprint_hash: footprint_hash(footprint)?,
        models: steps.collect(),
        measured: measured(cx, footprint),
        candidates,
    }))
}

/// What an equal order code is worth beside these manufacturers.
fn evidence(manufacturer: &str, other: &Fields) -> Evidence {
    match (manufacturer.trim(), other.manufacturer.trim()) {
        ("", _) | (_, "") => Evidence::MpnAlone,
        (a, b) if same_code(a, b) => Evidence::SameOrderCode,
        _ => Evidence::OtherManufacturer,
    }
}

/// The Library's version of what is placed; `None` when what it chose has no native Model.
fn update(
    cx: &Context<'_>,
    index: &LibraryIndex,
    placed: &Placed,
    before: &Footprint,
) -> Result<Option<Candidate>, CommandError> {
    let aspects = [Aspect::Footprints, Aspect::Appearance];
    let (sides, command, params) = if placed.linked {
        let p = UpdateParams {
            aspects: Some(aspects.to_vec()),
            ..UpdateParams::default()
        };
        let params = json!({"components": [placed.of], "aspects": aspects});
        let sides = updated(cx, &p, placed.of, &HOST)?;
        (sides, "schematic.component.update_from_library", params)
    } else {
        let instance = instance(cx, placed.of)?;
        let params = json!({"footprints": [placed.of], "aspects": aspects});
        let sides = pcb_update::sides(cx, instance, Some(&aspects), None)?;
        (sides, "pcb.footprint.update_from_library", params)
    };
    let native = |side: &Side| side.footprint.as_ref().is_some_and(has_native);
    if !native(&sides.after) {
        return Ok(None);
    }
    let of = placed.part.unwrap_or(before.uuid);
    let name = index.part(of).map(|p| p.name.clone());
    let named = (
        of,
        name.unwrap_or_else(|| before.name.clone()),
        vec![Evidence::SamePart],
    );
    candidate(cx, index, sides, named, (command, params)).map(Some)
}

/// `part`, on its Footprint `to`, in the place of what is placed.
fn replace(
    cx: &Context<'_>,
    index: &LibraryIndex,
    placed: &Placed,
    (part, to, evidence): (&PartCopy, Uuid, Evidence),
) -> Result<Candidate, CommandError> {
    let uuid = part.part.uuid;
    let (sides, command, params) = if placed.linked {
        let p = ReplaceParams {
            components: vec![placed.of],
            part: uuid,
            keep_fields: Default::default(),
            footprint: Some(to),
            reviewed: vec![],
        };
        let params = json!({"components": [placed.of], "part": uuid, "footprint": to});
        let sides = replaced(cx, &p, placed.of, &HOST)?;
        (sides, "schematic.component.replace_part", params)
    } else {
        let with = BoardReplace {
            of: placed.of,
            part: uuid,
            footprint: Some(to),
        };
        let params = json!({
            "footprints": [placed.of],
            "replace": [{"of": placed.of, "part": uuid, "footprint": to}],
        });
        let instance = instance(cx, placed.of)?;
        let sides = pcb_update::sides(cx, instance, None, Some(&with))?;
        (sides, "pcb.footprint.update_from_library", params)
    };
    let named = (uuid, part.part.name.clone(), vec![evidence]);
    candidate(cx, index, sides, named, (command, params))
}

fn instance<'a>(cx: &'a Context<'_>, uuid: Uuid) -> Result<&'a FootprintInstance, CommandError> {
    (pcb(cx)?.footprint(uuid)).ok_or_else(|| CommandError::internal("a Footprint is gone"))
}

/// How the two `sides` compare, one kind of difference at a time.
fn candidate(
    cx: &Context<'_>,
    index: &LibraryIndex,
    Sides {
        before,
        after,
        review,
        problems,
        lost_local_edits,
    }: Sides,
    (part, part_name, evidence): (Uuid, String, Vec<Evidence>),
    (command, params): (&'static str, Value),
) -> Result<Candidate, CommandError> {
    let (Some(old), Some(new)) = (&before.footprint, &after.footprint) else {
        return Err(CommandError::internal("a candidate without a Footprint"));
    };
    let change = footprint_change(old, new, cx);
    let mut looks = Vec::new();
    let was = Held {
        look: before.appearance.part.as_ref(),
        footprints: vec![old],
    };
    let will = Held {
        look: after.appearance.part.as_ref(),
        footprints: vec![new],
    };
    look_changes(&was, &will, cx, &mut looks);
    let (mut contacts, mut configurations) = (Contacts::default(), Vec::new());
    for body in &new.bodies {
        let Body::Model(model) = body else { continue };
        if model.native.is_none() {
            continue;
        }
        if let Ok(found) = check_contacts(new, model, &|model| cx.model_contacts(model)) {
            contacts.count += found.contacts.len();
            for contact in &found.contacts {
                let fits = contact.fits.iter().flat_map(|fit| &fit.faults);
                let mut codes: Vec<_> = contact.faults.iter().chain(fits).map(|f| f.code).collect();
                codes.sort_unstable();
                codes.dedup();
                if !codes.is_empty() {
                    let number = contact.number.clone();
                    contacts.faults.push(UnfitContact { number, codes });
                }
            }
            (contacts.bare).extend(found.bare.into_iter().map(|pad| pad.number));
        }
        if let Some(Ok(choices)) = cx.model_choices(model)
            && choices.configurations.len() > 1
        {
            configurations.extend(choices.configurations.into_iter().map(|s| s.name));
        }
    }
    Ok(Candidate {
        part,
        part_name,
        library: (index.library_of(part)).map_or_else(String::new, |l| l.info.name.clone()),
        footprint: new.uuid,
        footprint_name: new.name.clone(),
        evidence,
        review,
        measured: measured(cx, new),
        contacts,
        configurations,
        layout: Some(change),
        looks,
        lost_local_edits,
        problems,
        command,
        params,
    })
}

/// The box round the Models of `footprint`; `None` when none can be measured.
fn measured(cx: &Context<'_>, footprint: &Footprint) -> Option<Measured> {
    let mut out: Option<Measured> = None;
    for body in &footprint.bodies {
        let Body::Model(model) = body else { continue };
        let Some(bounds) = cx.model_info(&model.uses()).and_then(|info| info.bounds) else {
            continue;
        };
        for corner in bounds.corners() {
            let at = model.place(corner).map(|mm| (mm * 1e6).round() as i64);
            let own = out.get_or_insert(Measured { min: at, max: at });
            own.min = std::array::from_fn(|axis| own.min[axis].min(at[axis]));
            own.max = std::array::from_fn(|axis| own.max[axis].max(at[axis]));
        }
    }
    out
}
