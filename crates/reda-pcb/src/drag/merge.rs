//! Merge Collinear: after a drag, a changed straight segment that lines up with its lone
//! neighbour merges into one segment with it, and a changed Arc Track meeting a lone
//! neighbour arc of the same circle end to end merges into one arc with it.

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, Track, TrackGeometry, Uuid};

use super::translate::{SNAP, cross, dot, sub, vec};
use super::{Options, Plan};
use crate::copper::{Copper, Item};

/// Merges collinear joints the plan made, while `options.merge_collinear`. `moved` is the
/// Via or Free Pad the plan carries, which counts at its new place.
pub(super) fn run(
    pcb: &PcbDocument,
    copper: &Copper,
    plan: &mut Plan,
    options: Options,
    moved: Option<Item>,
) {
    if !options.merge_collinear {
        return;
    }
    while let Some((keep, gone)) = next(pcb, copper, plan, moved) {
        if let Some(t) = plan.modified.iter_mut().find(|t| t.uuid == keep.uuid) {
            *t = keep;
        } else if let Some(t) = plan.created.iter_mut().find(|t| t.uuid == keep.uuid) {
            *t = keep;
        }
        if plan.created.iter().any(|t| t.uuid == gone) {
            plan.created.retain(|t| t.uuid != gone);
        } else {
            plan.modified.retain(|t| t.uuid != gone);
            plan.deleted.push(gone);
        }
    }
}

/// The Tracks on `layer` with an end at `at` as the plan leaves the board: the plan's own,
/// then the board's it leaves alone, found in the Copper index.
pub(super) fn after(
    pcb: &PcbDocument,
    copper: &Copper,
    plan: &Plan,
    layer: Uuid,
    at: Point,
) -> Vec<Track> {
    let ends_here = |t: &Track| {
        let (p, q) = t.geometry.ends();
        t.layer == layer && (p == at || q == at)
    };
    let planned = |uuid: Uuid| {
        plan.deleted.contains(&uuid)
            || plan.modified.iter().any(|m| m.uuid == uuid)
            || plan.created.iter().any(|c| c.uuid == uuid)
    };
    let mut out: Vec<Track> = plan
        .modified
        .iter()
        .chain(&plan.created)
        .filter(|t| ends_here(t))
        .cloned()
        .collect();
    out.extend(
        super::ending_at(pcb, copper, layer, at)
            .filter(|t| !planned(t.uuid))
            .cloned(),
    );
    out
}

/// The next merge: the changed segment, grown over its neighbour, and the neighbour.
fn next(
    pcb: &PcbDocument,
    copper: &Copper,
    plan: &Plan,
    moved: Option<Item>,
) -> Option<(Track, Uuid)> {
    let changed = plan.modified.iter().chain(&plan.created);
    for t in changed {
        if t.locked {
            continue;
        }
        let (from, to) = t.geometry.ends();
        for (at, start) in [(from, to), (to, from)] {
            let tracks = after(pcb, copper, plan, t.layer, at);
            let mut here = tracks.iter().filter(|o| o.uuid != t.uuid);
            let (Some(o), None) = (here.next(), here.next()) else {
                continue;
            };
            if o.locked
                || pcb.pattern_of_track(o.uuid).is_some()
                || o.width != t.width
                || o.net != t.net
                || o.teardrop != t.teardrop
            {
                continue;
            }
            if let TrackGeometry::Arc { .. } = t.geometry {
                // `t` keeps its direction: the arc from its start through its end.
                let whole = if at == to {
                    crate::arc_track::merged(&t.geometry, &o.geometry, at)
                } else {
                    crate::arc_track::merged(&o.geometry, &t.geometry, at)
                };
                if let Some(whole) = whole
                    && !solid(copper, plan, moved, t.layer, at)
                {
                    let mut keep = t.clone();
                    keep.geometry = whole;
                    return Some((keep, o.uuid));
                }
                continue;
            }
            let TrackGeometry::Line { from: p, to: q } = o.geometry else {
                continue;
            };
            let beyond = if p == at { q } else { p };
            let along = sub(vec(at), vec(start));
            let on = sub(vec(beyond), vec(at));
            let len = along.0.hypot(along.1);
            if len == 0.0 || (cross(along, on) / len).abs() > SNAP || dot(along, on) <= 0.0 {
                continue;
            }
            if solid(copper, plan, moved, t.layer, at) {
                continue;
            }
            let mut keep = t.clone();
            keep.geometry = if at == to {
                TrackGeometry::Line { from, to: beyond }
            } else {
                TrackGeometry::Line { from: beyond, to }
            };
            return Some((keep, o.uuid));
        }
    }
    None
}

/// Whether a Pad, Free Pad or Via sits at `at` on `layer` once the plan is done.
pub(super) fn solid(
    copper: &Copper,
    plan: &Plan,
    moved: Option<Item>,
    layer: Uuid,
    at: Point,
) -> bool {
    let fixed = copper.items_at(layer, at).into_iter().any(|i| {
        Some(i) != moved
            && matches!(
                i,
                Item::Pad { .. } | Item::FreePad { .. } | Item::Via { .. }
            )
    });
    let carried = moved.is_some_and(|item| {
        copper
            .items_at(
                layer,
                Point::new(Nm(at.x.0 - plan.by.x.0), Nm(at.y.0 - plan.by.y.0)),
            )
            .contains(&item)
    });
    fixed || carried
}
