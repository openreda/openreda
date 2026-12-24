//! What Update from Library needs to know of Models, records and the board,
//! for `reda-schematic`'s
//! Commands on Components and `pcb.footprint.update_from_library` alike.

use std::collections::BTreeSet;
use std::sync::Arc;

use reda_3d::Model;
use reda_command::{CommandError, Context};
use reda_model::local_edit::LocalEdit;
use reda_model::look::same_layout;
use reda_model::{Appearance, Body, Fields, Footprint, Uuid};
use reda_schematic::{
    Aspect, Held, ReplaceParams, Side, Unprinted, UpdateHost, UpdateParams, replaced, updated,
};

use crate::appearance::{LookCache, Note, looks_of};
use crate::capture::subject::UpdateSide;
use crate::commands::pcb_update::{self, BoardReplace};
use crate::models::Wanted;

/// The host of `reda-schematic`'s update Commands.
pub(crate) const HOST: UpdateHost = UpdateHost {
    lost_local_edits,
    footprint_hash: crate::library::footprint_hash,
    missing,
    unprinted,
};

/// The local edits on the board that an Update from Library removes from `component`, whose
/// Footprint becomes `after` (`None` for none): those of its Locally Edited Footprint, when
/// `after` has another layout than the copy it was edited from.
fn lost_local_edits(
    cx: &Context<'_>,
    component: Uuid,
    after: Option<(&Footprint, &str)>,
) -> Vec<LocalEdit> {
    let Some(pcb) = cx.project().ok().and_then(|p| p.pcb()) else {
        return Vec::new();
    };
    let mut placed = pcb.footprints();
    let placed = placed
        .find(|i| (i.component.as_ref()).is_some_and(|c| c.path.is_empty() && c.uuid == component));
    let Some(copy) = placed.and_then(|i| pcb.footprint_copy(i.footprint)) else {
        return Vec::new();
    };
    let base = (copy.edited_from.as_ref()).and_then(|from| pcb.footprint_copy(from.uuid));
    let kept = after.is_some_and(|(after, hash)| {
        after.uuid == copy.footprint.uuid
            && (copy.sync_hash() == hash
                || base.is_some_and(|base| same_layout(&base.footprint, after, cx)))
    });
    match kept {
        true => Vec::new(),
        false => crate::sync::lost_local_edits_of(pcb, copy),
    }
}

/// What `after` needs that is lost or damaged and `before` didn't already need, in words.
pub(crate) fn missing(cx: &Context<'_>, before: &Held<'_>, after: &Held<'_>) -> Vec<String> {
    let find = |hash: &str| cx.model_text(hash);
    let needs = |held: &Held<'_>| -> BTreeSet<String> {
        let wanted = Wanted::of(held.footprints.iter().copied(), &find);
        let wanted = wanted.with_looks(held.look, &find);
        wanted.files().map(|(hash, _)| hash.to_owned()).collect()
    };
    let old = needs(before);
    let mut out = Vec::new();
    for hash in needs(after).difference(&old) {
        let bytes = find(hash);
        let why = match bytes {
            None => "is missing",
            Some(bytes) if reda_package::sha256_hex(&bytes) != *hash => "is damaged",
            Some(_) => continue,
        };
        // A Model is known by its file's name, a record only by its digest.
        let bodies = after.footprints.iter().flat_map(|f| &f.bodies);
        let name = bodies.into_iter().find_map(|body| match body {
            Body::Model(body) if body.model == **hash => Some(body.file_name.clone()),
            _ => None,
        });
        out.push(match name {
            Some(name) => format!("the Model {name} {why}"),
            None => format!("record {} {why}", hash.get(..12).unwrap_or(hash)),
        });
    }
    out
}

/// The print that a Component with these `fields` leaves out on the Footprints of `held`, by
/// role and why. What is lost is [`missing`]'s to say.
pub(crate) fn unprinted(
    cx: &Context<'_>,
    held: &Held<'_>,
    fields: &Fields,
) -> Result<Unprinted, CommandError> {
    if held.look.is_none() {
        return Ok(Vec::new());
    }
    let meshes = crate::mesh_cache::mesh_cache(cx.user_dirs());
    let find = |hash: &str| cx.model_text(hash);
    let appearance = Appearance {
        part: held.look.cloned(),
        ..Appearance::default()
    };
    let cache = LookCache::default();
    let mut out = Vec::new();
    for footprint in &held.footprints {
        let models: Vec<_> = (footprint.bodies.iter())
            .filter_map(|body| match body {
                Body::Model(body) if body.native.is_some() => {
                    let shown = appearance.uses(body);
                    let model = Arc::new(Model::load(&meshes, &shown, &find));
                    Some((body.uuid, shown, model))
                }
                _ => None,
            })
            .collect();
        let models = models
            .iter()
            .map(|(body, shown, model)| (*body, shown, model));
        let Ok(looks) = looks_of(&appearance, fields, models, &find, &cache, true) else {
            continue;
        };
        for note in looks.iter().flat_map(|(_, look)| &look.notes) {
            if let Note::Omitted { role, why } = note
                && !out.iter().any(|(r, _)| r == role)
            {
                out.push((role.clone(), why.clone()));
            }
        }
    }
    Ok(out)
}

/// An update or a Replace that isn't applied, for one Component or Footprint.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Taking<'a> {
    pub aspects: Option<&'a [Aspect]>,
    /// Another Part in its place, and which of its Footprints.
    pub part: Option<Uuid>,
    pub footprint: Option<Uuid>,
}

/// How `of`, a Component or a Footprint on the board alone, is drawn on one side of an
/// update that takes `what`.
pub(crate) fn side_of(
    cx: &Context<'_>,
    of: Uuid,
    side: UpdateSide,
    what: Taking<'_>,
) -> Result<Side, CommandError> {
    let pcb = cx.project()?.pcb();
    let alone = pcb.and_then(|pcb| pcb.footprint(of));
    if let Some(instance) = alone.filter(|i| i.component.is_none()) {
        let with = what.part.map(|part| BoardReplace {
            of,
            part,
            footprint: what.footprint,
        });
        let sides = pcb_update::sides(cx, instance, what.aspects, with.as_ref())?;
        return Ok(match side {
            UpdateSide::Before | UpdateSide::Board => sides.before,
            UpdateSide::After => sides.after,
        });
    }
    // A Footprint of a Component stands for the Component.
    let component = alone.and_then(|i| i.component.as_ref()).map(|c| c.uuid);
    let component = component.unwrap_or(of);
    if side == UpdateSide::Board {
        let placed = pcb.into_iter().flat_map(|pcb| pcb.footprints()).find(|i| {
            (i.component.as_ref()).is_some_and(|c| c.path.is_empty() && c.uuid == component)
        });
        let (Some(pcb), Some(placed)) = (pcb, placed) else {
            return Err(CommandError::not_found("it isn't on the board"));
        };
        return Ok(pcb_update::placed_side(pcb, placed));
    }
    let sides = match what.part {
        Some(part) => {
            let params = ReplaceParams {
                components: vec![component],
                part,
                keep_fields: Default::default(),
                footprint: what.footprint,
                reviewed: vec![],
            };
            replaced(cx, &params, component, &HOST)?
        }
        None => {
            let params = UpdateParams {
                aspects: what.aspects.map(<[Aspect]>::to_vec),
                ..UpdateParams::default()
            };
            updated(cx, &params, component, &HOST)?
        }
    };
    Ok(match side {
        UpdateSide::After => sides.after,
        _ => sides.before,
    })
}
