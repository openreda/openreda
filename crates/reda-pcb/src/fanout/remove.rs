//! The fanouts `pcb.fanout.remove` deletes.
//!
//! - **A fanout** is the Track run from a Pad up to and including its first Via: from a
//!   Track with an end on the Pad, on through each Track that alone continues it, to the
//!   Via at its far end. A Via that touches the Pad itself is a fanout with no run.
//! - **It stays when routed:** another Track attached to its Via, or to a Track of its run
//!   (a branch), makes it routed copper. A Zone connection does not protect it, and nor
//!   does a Pad or Via its Via touches.
//! - **Locked copper is skipped:** a fanout with a locked Track or Via stays.

use std::collections::BTreeSet;

use reda_model::{PadRef, PcbDocument, Uuid};
use schemars::JsonSchema;
use serde::Serialize;

use crate::copper::{Copper, Item};

/// Why a fanout stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Kept {
    /// Another Track leaves its Via or its run.
    Routed,
    /// A Track or the Via is locked.
    Locked,
}

/// One fanout of a Pad, and whether it goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Removal {
    pub pad: PadRef,
    /// The run from the Pad, in order; empty for a Via on the Pad.
    pub tracks: Vec<Uuid>,
    pub via: Uuid,
    /// Why it stays; left out when it is removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kept: Option<Kept>,
}

/// The fanouts of the surface-mount Pads among `pads`, in order, each Via once.
pub fn removals(pcb: &PcbDocument, copper: &Copper, pads: &[PadRef]) -> Vec<Removal> {
    let mut out: Vec<Removal> = Vec::new();
    let mut vias = BTreeSet::new();
    for target in super::targets(pcb, copper, pads) {
        let pad = Item::Pad {
            footprint: target.pad.footprint,
            pad: target.pad.pad,
        };
        let mut found: Vec<(Vec<Uuid>, Uuid)> = copper
            .contacts(pad)
            .filter_map(|item| match item {
                Item::Track { uuid } => run(pcb, copper, pad, target.layer, uuid),
                _ => None,
            })
            .collect();
        let reached: BTreeSet<Uuid> = found.iter().map(|(_, via)| *via).collect();
        found.extend(copper.contacts(pad).filter_map(|item| match item {
            Item::Via { uuid } if !reached.contains(&uuid) => Some((Vec::new(), uuid)),
            _ => None,
        }));
        for (tracks, via) in found {
            if !vias.insert(via) {
                continue;
            }
            let kept = kept(pcb, copper, pad, &tracks, via);
            out.push(Removal {
                pad: target.pad,
                tracks,
                via,
                kept,
            });
        }
    }
    out
}

/// The run from `pad` that starts with `first`, and the Via it reaches; `None` when it
/// branches, meets other copper or ends in the open first.
fn run(
    pcb: &PcbDocument,
    copper: &Copper,
    pad: Item,
    layer: Uuid,
    first: Uuid,
) -> Option<(Vec<Uuid>, Uuid)> {
    let track = pcb.track(first)?;
    if track.layer != layer {
        return None;
    }
    let (a, b) = track.geometry.ends();
    let on_pad = |p| copper.items_at(layer, p).contains(&pad);
    let mut at = match (on_pad(a), on_pad(b)) {
        (true, false) => b,
        (false, true) => a,
        _ => return None,
    };
    let mut tracks = vec![first];
    let mut current = first;
    loop {
        let here: Vec<Item> = copper
            .items_at(layer, at)
            .into_iter()
            .filter(|i| {
                !i.is_artwork()
                    && !matches!(i, Item::Zone { .. })
                    && *i != Item::Track { uuid: current }
            })
            .collect();
        if let Some(via) = here.iter().find_map(|i| match i {
            Item::Via { uuid } => Some(*uuid),
            _ => None,
        }) {
            return Some((tracks, via));
        }
        let [Item::Track { uuid }] = here.as_slice() else {
            return None;
        };
        if tracks.contains(uuid) {
            return None;
        }
        let next = pcb.track(*uuid)?;
        let (a, b) = next.geometry.ends();
        at = if a == at {
            b
        } else if b == at {
            a
        } else {
            return None;
        };
        tracks.push(*uuid);
        current = *uuid;
    }
}

/// Why the fanout of `tracks` and `via` from `pad` stays, if it does.
fn kept(pcb: &PcbDocument, copper: &Copper, pad: Item, tracks: &[Uuid], via: Uuid) -> Option<Kept> {
    let ours: BTreeSet<Item> = tracks
        .iter()
        .map(|&uuid| Item::Track { uuid })
        .chain([Item::Via { uuid: via }, pad])
        .collect();
    let other_track = |item: Item| matches!(item, Item::Track { .. }) && !ours.contains(&item);
    let routed = copper.contacts(Item::Via { uuid: via }).any(other_track)
        || tracks.iter().any(|&uuid| {
            copper
                .contacts(Item::Track { uuid })
                .any(|i| other_track(i) || matches!(i, Item::Via { uuid } if uuid != via))
        });
    if routed {
        return Some(Kept::Routed);
    }
    let locked = pcb.via(via).is_some_and(|v| v.locked)
        || tracks.iter().any(|&t| {
            pcb.track(t).is_some_and(|t| t.locked)
                || pcb.pattern_of_track(t).is_some_and(|p| p.locked)
        });
    locked.then_some(Kept::Locked)
}
