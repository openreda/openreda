//! Track runs from a Footprint's Pads: segments joined end to end, and Vias, until the run
//! ends or can't be followed as one.

use std::collections::BTreeSet;

use reda_model::geom::Point;
use reda_model::{PcbDocument, Uuid};

use super::Carried;
use crate::copper::{Copper, Item};

/// Where a run from a Pad ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum End {
    /// Another Pad of a Footprint, or the Pad it started on.
    Pad(Item),
    /// A Via, where the run stops at the first.
    Via,
    /// It touches nothing there.
    Free,
    /// A T-junction, a Zone-only connection, other copper, or copper that is locked or a
    /// Tuning Pattern's: nothing that can be carried along.
    Held,
}

/// The copper of a run, in order from its Pad.
#[derive(Clone, Debug)]
pub(super) struct Run {
    pub tracks: Vec<Uuid>,
    pub vias: Vec<Uuid>,
    pub end: End,
}

/// The runs from Pad `pad`: one for each Track that ends on it. With `through`, a run goes
/// on through its Vias.
pub(super) fn from_pad(pcb: &PcbDocument, copper: &Copper, pad: Item, through: bool) -> Vec<Run> {
    let mut out = Vec::new();
    let Some(net) = copper.net(pad) else {
        return out;
    };
    for item in copper.contacts(pad) {
        let Item::Track { uuid } = item else {
            continue;
        };
        let Some(track) = pcb.track(uuid).filter(|t| t.net == Some(net)) else {
            continue;
        };
        let (from, to) = track.geometry.ends();
        let on = |p: Point| copper.items_at(track.layer, p).contains(&pad);
        // Which end the run leaves the Pad by.
        let far = match (on(from), on(to)) {
            (true, false) => to,
            (false, true) => from,
            _ => continue,
        };
        out.push(follow(pcb, copper, net, pad, (uuid, far), through));
    }
    out
}

/// Follows the run that leaves `pad` along the Track `first` towards its end at the point.
fn follow(
    pcb: &PcbDocument,
    copper: &Copper,
    net: Uuid,
    pad: Item,
    first: (Uuid, Point),
    through: bool,
) -> Run {
    let mut run = Run {
        tracks: Vec::new(),
        vias: Vec::new(),
        end: End::Held,
    };
    // The nodes the run's copper meets other copper at.
    let mut nodes = vec![pad];
    nodes.extend(vias_on(pcb, copper, pad));
    let (mut track, mut at) = first;
    let end = loop {
        let t = pcb.track(track).expect("a Track of the board");
        if t.locked || pcb.pattern_of_track(track).is_some() {
            return run;
        }
        run.tracks.push(track);
        let here: Vec<Item> = (copper.items_at(t.layer, at).into_iter())
            .filter(|i| copper.net(*i) == Some(net) && !i.is_artwork())
            .filter(|i| !matches!(i, Item::Track { uuid } if run.tracks.contains(uuid)))
            .collect();
        if let Some(pad) = here.iter().find(|i| matches!(i, Item::Pad { .. })) {
            nodes.push(*pad);
            nodes.extend(vias_on(pcb, copper, *pad));
            break End::Pad(*pad);
        }
        if let Some(Item::Via { uuid }) = here.iter().find(|i| matches!(i, Item::Via { .. })) {
            if run.vias.contains(uuid) || pcb.via(*uuid).is_none_or(|v| v.locked) {
                return run;
            }
            run.vias.push(*uuid);
            nodes.push(Item::Via { uuid: *uuid });
            if !through {
                break End::Via;
            }
            match beyond(pcb, copper, net, *uuid, &run) {
                Some(next) => {
                    (track, at) = next;
                    continue;
                }
                None => return run,
            }
        }
        match here[..] {
            [] if run.tracks.iter().any(|t| fills_reach(copper, net, *t)) => return run,
            [] => break End::Free,
            [Item::Track { uuid }] => {
                let (from, to) = pcb.track(uuid).expect("a Track").geometry.ends();
                (track, at) = match (from == at, to == at) {
                    (true, false) => (uuid, to),
                    (false, true) => (uuid, from),
                    _ => return run,
                };
            }
            _ => return run,
        }
    };
    if joined_between(pcb, copper, net, &run, &nodes) {
        return run;
    }
    run.end = end;
    run
}

/// Whether a Zone fill of `net` touches the Track.
fn fills_reach(copper: &Copper, net: Uuid, track: Uuid) -> bool {
    (copper.contacts(Item::Track { uuid: track }))
        .any(|i| matches!(i, Item::Zone { .. }) && copper.net(i) == Some(net))
}

/// The Vias of its Net with their centre on Pad `pad`.
fn vias_on(pcb: &PcbDocument, copper: &Copper, pad: Item) -> Vec<Item> {
    let on_it = |item: &Item| {
        let Item::Via { uuid } = item else {
            return false;
        };
        copper.net(*item) == copper.net(pad)
            && pcb.via(*uuid).is_some_and(|v| {
                let mut layers = pcb.copper_layers();
                layers.any(|l| copper.items_at(l.uuid, v.at).contains(&pad))
            })
    };
    copper.contacts(pad).filter(on_it).collect()
}

/// The one Track that leaves Via `via` other than the run's, and its far end; `None` where
/// none or several do, or a Pad sits there.
fn beyond(
    pcb: &PcbDocument,
    copper: &Copper,
    net: Uuid,
    via: Uuid,
    run: &Run,
) -> Option<(Uuid, Point)> {
    let node = Item::Via { uuid: via };
    let mut next = None;
    for item in copper.contacts(node) {
        if copper.net(item) != Some(net) || matches!(item, Item::Zone { .. }) || item.is_artwork() {
            continue;
        }
        let Item::Track { uuid } = item else {
            return None;
        };
        if run.tracks.contains(&uuid) {
            continue;
        }
        let t = pcb.track(uuid)?;
        let (from, to) = t.geometry.ends();
        let on = |p: Point| copper.items_at(t.layer, p).contains(&node);
        let far = match (on(from), on(to)) {
            (true, false) => to,
            (false, true) => from,
            _ => return None,
        };
        if next.replace((uuid, far)).is_some() {
            return None;
        }
    }
    next
}

/// Whether other copper of the Net joins the run anywhere but at `nodes`, its Pads and
/// Vias. A Zone fill the run crosses is no joint: it is filled again round the copper.
fn joined_between(
    pcb: &PcbDocument,
    copper: &Copper,
    net: Uuid,
    run: &Run,
    nodes: &[Item],
) -> bool {
    let own: BTreeSet<Item> = (run.tracks.iter().map(|t| Item::Track { uuid: *t }))
        .chain(nodes.iter().copied())
        .collect();
    let at_node = |item: Item| {
        let Item::Track { uuid } = item else {
            return false;
        };
        let Some(t) = pcb.track(uuid) else {
            return false;
        };
        let (from, to) = t.geometry.ends();
        [from, to]
            .iter()
            .any(|p| (copper.items_at(t.layer, *p).iter()).any(|i| nodes.contains(i)))
    };
    run.tracks.iter().any(|t| {
        copper.contacts(Item::Track { uuid: *t }).any(|item| {
            copper.net(item) == Some(net)
                && !own.contains(&item)
                && !item.is_artwork()
                && !matches!(item, Item::Zone { .. })
                && !at_node(item)
        })
    })
}

/// The Pads of `footprint`, as copper.
pub(super) fn pads(pcb: &PcbDocument, footprint: Uuid) -> Vec<Item> {
    let Some(instance) = pcb.footprint(footprint) else {
        return Vec::new();
    };
    (crate::placed::placed_pads(pcb, instance).into_iter())
        .map(|p| Item::Pad {
            footprint,
            pad: p.pad,
        })
        .collect()
}

/// The relevant routing of `footprint`:
///
/// - **Fanout:** the run from a Pad up to and including its first Via, or a Via on the
///   Pad itself.
/// - **Escape:** a run from a Pad that ends free.
/// - **Between-pin:** a run joining two of its Pads, Vias included.
pub(super) fn relevant(pcb: &PcbDocument, copper: &Copper, footprint: Uuid) -> Carried {
    let between = between(pcb, copper, &[footprint]);
    let mut tracks: BTreeSet<Uuid> = between.tracks.into_iter().collect();
    let mut vias: BTreeSet<Uuid> = between.vias.into_iter().collect();
    for pad in pads(pcb, footprint) {
        for run in from_pad(pcb, copper, pad, false) {
            if matches!(run.end, End::Via | End::Free) {
                tracks.extend(run.tracks);
                vias.extend(run.vias);
            }
        }
        let on_it = vias_on(pcb, copper, pad).into_iter().map(|v| v.object());
        vias.extend(on_it.filter(|v| pcb.via(*v).is_some_and(|v| !v.locked)));
    }
    Carried {
        tracks: tracks.into_iter().collect(),
        vias: vias.into_iter().collect(),
        ops: Vec::new(),
    }
}

/// The runs whose two ends both sit on Pads of `footprints`, Vias included.
pub(super) fn between(pcb: &PcbDocument, copper: &Copper, footprints: &[Uuid]) -> Carried {
    let mut tracks = BTreeSet::new();
    let mut vias = BTreeSet::new();
    for pad in footprints.iter().flat_map(|f| pads(pcb, *f)) {
        for run in from_pad(pcb, copper, pad, true) {
            if let End::Pad(Item::Pad { footprint, .. }) = run.end
                && footprints.contains(&footprint)
            {
                tracks.extend(run.tracks);
                vias.extend(run.vias);
            }
        }
    }
    Carried {
        tracks: tracks.into_iter().collect(),
        vias: vias.into_iter().collect(),
        ops: Vec::new(),
    }
}
