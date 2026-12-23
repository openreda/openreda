//! Where a pair route starts and ends:
//! the copper under a click, its pair, and the partner of the same kind on the
//! pair's other Net.

use reda_model::geom::{Nm, Point};
use reda_model::{DiffPair, PcbDocument, TrackGeometry, Uuid};
use schemars::JsonSchema;
use serde::Serialize;

use crate::copper::{Copper, Item};
use crate::diff_pair::coupling::Windows;

/// What a pair route starts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StartKind {
    /// A Footprint Pad or a Free Pad of each Net.
    Pad,
    /// A Via of each Net.
    Via,
    /// A free Track end of each Net.
    TrackEnd,
    /// A Ratsnest line of each Net, at its end nearest the click.
    Ratsnest,
    /// The middle of a straight coupled stretch: both Tracks are split there.
    Split,
}

/// Why a click starts no pair route. Each gives a status note and runs no Command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// The copper's Net is in no Differential Pair.
    NoPair,
    /// Nothing to start on: free space, or copper that is no start point (the middle of
    /// a Track that is not coupled).
    FreeSpace,
    /// No free end of the same kind on the pair's other Net.
    NoPartner,
    /// The middle of a coupled stretch of which a Track is locked or a segment of a Tuning
    /// Pattern: it can't be split there.
    Locked,
}

/// A pair route's start: one point per Net, positive first, on one Layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairStart {
    pub pair: Uuid,
    /// The pair's positive and negative Nets.
    pub nets: [Uuid; 2],
    pub layer: Uuid,
    /// Where each Net's Track starts.
    pub at: [Point; 2],
    pub kind: StartKind,
    /// The copper started on, which no target may be.
    pub objects: Vec<Uuid>,
    /// For a split, each Net's Track split at its start point.
    pub split: Option<[Uuid; 2]>,
}

/// How far a Track end reaches for a click: a click on its round end cap starts there.
pub(in crate::route) fn on_end(track_width: Nm, end: Point, at: Point) -> bool {
    distance(end, at) <= track_width.0 as f64 / 2.0 + 1.0
}

pub(in crate::route) fn distance(a: Point, b: Point) -> f64 {
    ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64)
}

pub(in crate::route) fn kind_of(item: Item) -> Option<StartKind> {
    match item {
        Item::Pad { .. } | Item::FreePad { .. } => Some(StartKind::Pad),
        Item::Via { .. } => Some(StartKind::Via),
        Item::Track { .. } => Some(StartKind::TrackEnd),
        _ => None,
    }
}

/// Whether `item` has copper on `layer` at its centre.
fn on_layer(copper: &Copper, item: Item, layer: Uuid) -> bool {
    copper
        .anchors(item)
        .first()
        .is_some_and(|&at| copper.items_at(layer, at).contains(&item))
}

/// Whether the Track end `end` of `track` on `layer` joins nothing else of its Net.
pub(in crate::route) fn free_end(copper: &Copper, track: Item, layer: Uuid, end: Point) -> bool {
    let net = copper.net(track);
    !copper.items_at(layer, end).into_iter().any(|i| {
        i != track && !i.is_artwork() && !matches!(i, Item::Zone { .. }) && copper.net(i) == net
    })
}

/// The ends of `kind` on `net` and `layer`, each with its object: Pad and Via centres, or
/// free Track ends.
pub(in crate::route) fn ends_of(
    copper: &Copper,
    net: Uuid,
    layer: Uuid,
    kind: StartKind,
) -> Vec<(Point, Uuid)> {
    copper
        .net_items(net)
        .filter(|&i| kind_of(i) == Some(kind))
        .flat_map(|item| -> Vec<(Point, Uuid)> {
            match kind {
                StartKind::TrackEnd => copper
                    .anchors(item)
                    .iter()
                    .copied()
                    .filter(|&end| {
                        copper.items_at(layer, end).contains(&item)
                            && free_end(copper, item, layer, end)
                    })
                    .map(|end| (end, item.object()))
                    .collect(),
                _ if on_layer(copper, item, layer) => {
                    vec![(copper.anchors(item)[0], item.object())]
                }
                _ => Vec::new(),
            }
        })
        .collect()
}

fn nearest(from: Point, found: Vec<(Point, Uuid)>) -> Option<(Point, Uuid)> {
    found
        .into_iter()
        .min_by(|a, b| distance(from, a.0).total_cmp(&distance(from, b.0)))
}

/// The pair's Net other than `net`, and the order (positive first) of `net`'s point.
fn partner_of(pair: &DiffPair, net: Uuid) -> (Uuid, usize) {
    if net == pair.positive {
        (pair.negative, 0)
    } else {
        (pair.positive, 1)
    }
}

/// The pair start a click at `at` makes: on the copper under it, `layers` tried in order
/// (the active Layer first), else on a Ratsnest line within `reach` of it.
pub fn start_at(
    pcb: &PcbDocument,
    copper: &Copper,
    layers: &[Uuid],
    at: Point,
    reach: Nm,
) -> Result<PairStart, Refusal> {
    for &layer in layers {
        let items: Vec<Item> = copper
            .items_at(layer, at)
            .into_iter()
            .filter(|i| kind_of(*i).is_some())
            .collect();
        // A Pad first, then a Via, then a Track.
        let Some(&item) = items.iter().min_by_key(|i| match i {
            Item::Pad { .. } | Item::FreePad { .. } => 0,
            Item::Via { .. } => 1,
            _ => 2,
        }) else {
            continue;
        };
        let net = copper.net(item).ok_or(Refusal::NoPair)?;
        let pair = pcb.diff_pair_of_net(net).ok_or(Refusal::NoPair)?;
        return match item {
            Item::Track { uuid } => track_start(pcb, copper, pair, layer, uuid, at),
            _ => {
                let kind = kind_of(item).expect("a start kind");
                let own = copper.anchors(item)[0];
                pick(copper, pair, layer, kind, (own, item.object()), net)
            }
        };
    }
    ratsnest_start(pcb, copper, layers, at, reach)
}

/// A start of `kind` at `own` on `net`, partnered with the nearest end of the same kind
/// on the pair's other Net.
fn pick(
    copper: &Copper,
    pair: &DiffPair,
    layer: Uuid,
    kind: StartKind,
    own: (Point, Uuid),
    net: Uuid,
) -> Result<PairStart, Refusal> {
    let (other, index) = partner_of(pair, net);
    let (at, object) =
        nearest(own.0, ends_of(copper, other, layer, kind)).ok_or(Refusal::NoPartner)?;
    Ok(ordered(pair, layer, kind, index, own, (at, object)))
}

fn ordered(
    pair: &DiffPair,
    layer: Uuid,
    kind: StartKind,
    index: usize,
    own: (Point, Uuid),
    partner: (Point, Uuid),
) -> PairStart {
    let (first, second) = if index == 0 {
        (own, partner)
    } else {
        (partner, own)
    };
    PairStart {
        pair: pair.uuid,
        nets: [pair.positive, pair.negative],
        layer,
        at: [first.0, second.0],
        kind,
        objects: vec![first.1, second.1],
        split: None,
    }
}

/// A start on a Track: at a free end, or in the middle of a straight coupled stretch.
fn track_start(
    pcb: &PcbDocument,
    copper: &Copper,
    pair: &DiffPair,
    layer: Uuid,
    uuid: Uuid,
    at: Point,
) -> Result<PairStart, Refusal> {
    let track = pcb.track(uuid).ok_or(Refusal::FreeSpace)?;
    let net = track.net.ok_or(Refusal::NoPair)?;
    let item = Item::Track { uuid };
    let (from, to) = track.geometry.ends();
    let end = [from, to]
        .into_iter()
        .filter(|&e| on_end(track.width, e, at))
        .min_by(|a, b| distance(*a, at).total_cmp(&distance(*b, at)));
    if let Some(end) = end {
        if free_end(copper, item, layer, end) {
            return pick(copper, pair, layer, StartKind::TrackEnd, (end, uuid), net);
        }
        return Err(Refusal::FreeSpace);
    }
    split_start(pcb, pair, layer, uuid, at)
}

/// A start in the middle of a straight coupled stretch: the point on the clicked Track
/// nearest the click, and the point square across from it on the nearest parallel Track
/// of the other Net that is coupled to it there.
fn split_start(
    pcb: &PcbDocument,
    pair: &DiffPair,
    layer: Uuid,
    uuid: Uuid,
    at: Point,
) -> Result<PairStart, Refusal> {
    let track = pcb.track(uuid).ok_or(Refusal::FreeSpace)?;
    let TrackGeometry::Line { from, to } = track.geometry else {
        return Err(Refusal::FreeSpace);
    };
    let net = track.net.ok_or(Refusal::NoPair)?;
    let own = project(at, from, to).ok_or(Refusal::FreeSpace)?;
    let (other, index) = partner_of(pair, net);
    let (lo, hi) = Windows::new(pcb, pair, layer).at(own);
    let partner = pcb
        .tracks()
        .filter(|t| t.net == Some(other) && t.layer == layer)
        .filter_map(|t| {
            let TrackGeometry::Line { from: a, to: b } = t.geometry else {
                return None;
            };
            if !parallel(from, to, a, b) {
                return None;
            }
            let there = project(own, a, b)?;
            let gap = distance(own, there) - (track.width.0 + t.width.0) as f64 / 2.0;
            (gap >= lo - 1.0 && gap <= hi + 1.0).then_some((there, t.uuid))
        })
        .min_by(|a, b| distance(own, a.0).total_cmp(&distance(own, b.0)))
        .ok_or(Refusal::FreeSpace)?;
    let held = |t: Uuid| crate::lock::is_locked(pcb, t) || pcb.pattern_of_track(t).is_some();
    if held(uuid) || held(partner.1) {
        return Err(Refusal::Locked);
    }
    let mut start = ordered(pair, layer, StartKind::Split, index, (own, uuid), partner);
    start.split = Some([start.objects[0], start.objects[1]]);
    Ok(start)
}

/// The point of `a`-`b` nearest `p`, rounded to the nanometre; `None` unless it lies
/// strictly inside the segment, a micrometre or more from each end.
fn project(p: Point, a: Point, b: Point) -> Option<Point> {
    let (dx, dy) = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
    let l2 = dx * dx + dy * dy;
    if l2 == 0.0 {
        return None;
    }
    let t = ((p.x.0 - a.x.0) as f64 * dx + (p.y.0 - a.y.0) as f64 * dy) / l2;
    let margin = 1_000.0 / l2.sqrt();
    if t <= margin || t >= 1.0 - margin {
        return None;
    }
    Some(Point::new(
        Nm((a.x.0 as f64 + t * dx).round() as i64),
        Nm((a.y.0 as f64 + t * dy).round() as i64),
    ))
}

pub(in crate::route) fn parallel(a: Point, b: Point, c: Point, d: Point) -> bool {
    let u = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
    let v = ((d.x.0 - c.x.0) as f64, (d.y.0 - c.y.0) as f64);
    let cross = u.0 * v.1 - u.1 * v.0;
    cross.abs() <= 1e-3 * u.0.hypot(u.1) * v.0.hypot(v.1)
}

/// A start on the Ratsnest line nearest `at`, within `reach`: at the line's end nearer
/// the click, partnered with the nearest Ratsnest line end of the other Net.
fn ratsnest_start(
    pcb: &PcbDocument,
    copper: &Copper,
    layers: &[Uuid],
    at: Point,
    reach: Nm,
) -> Result<PairStart, Refusal> {
    let line = copper
        .ratsnest()
        .into_iter()
        .map(|l| (super::rails::segment_distance(at, at, l.from, l.to), l))
        .filter(|(d, _)| *d <= reach.0 as f64)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, l)| l)
        .ok_or(Refusal::FreeSpace)?;
    let pair = pcb.diff_pair_of_net(line.net).ok_or(Refusal::NoPair)?;
    let (own, item) = if distance(at, line.from) <= distance(at, line.to) {
        (line.from, line.from_item)
    } else {
        (line.to, line.to_item)
    };
    let layer = layers
        .iter()
        .copied()
        .find(|&l| copper.items_at(l, own).contains(&item))
        .ok_or(Refusal::FreeSpace)?;
    let (other, index) = partner_of(pair, line.net);
    let ends: Vec<(Point, Uuid)> = copper
        .net_ratsnest(other)
        .into_iter()
        .flat_map(|l| [(l.from, l.from_item), (l.to, l.to_item)])
        .filter(|(p, i)| copper.items_at(layer, *p).contains(i))
        .map(|(p, i)| (p, i.object()))
        .collect();
    let partner = nearest(own, ends).ok_or(Refusal::NoPartner)?;
    Ok(ordered(
        pair,
        layer,
        StartKind::Ratsnest,
        index,
        (own, item.object()),
        partner,
    ))
}

/// How near a target of the other Net must be to count as beside the one the cursor
/// reached: four pitches, and at least 3 mm.
pub fn beside(pitch: Nm) -> f64 {
    (4 * pitch.0).max(3_000_000) as f64
}

/// The targets an auto-terminate ends on, positive first: when the cursor at `at` is on a
/// Pad, Via or Track end of either Net on `layer` (not one of `exclude`), and a target of
/// the same kind on the other Net is beside it.
pub fn targets_at(
    pcb: &PcbDocument,
    copper: &Copper,
    pair: &DiffPair,
    layer: Uuid,
    at: Point,
    pitch: Nm,
    exclude: &[Uuid],
) -> Option<[Point; 2]> {
    let mut items: Vec<Item> = copper
        .items_at(layer, at)
        .into_iter()
        .filter(|i| kind_of(*i).is_some() && !exclude.contains(&i.object()))
        .filter(|i| copper.net(*i).is_some_and(|n| pair.has_net(n)))
        .collect();
    items.sort_by_key(|i| matches!(i, Item::Track { .. }));
    let item = *items.first()?;
    let net = copper.net(item)?;
    let kind = kind_of(item)?;
    let own = match item {
        Item::Track { uuid } => {
            let track = pcb.track(uuid)?;
            let (from, to) = track.geometry.ends();
            [from, to]
                .into_iter()
                .find(|&e| on_end(track.width, e, at))?
        }
        _ => copper.anchors(item)[0],
    };
    let (other, index) = partner_of(pair, net);
    let found: Vec<(Point, Uuid)> = ends_of(copper, other, layer, kind)
        .into_iter()
        .filter(|(_, o)| !exclude.contains(o))
        .collect();
    let (there, _) = nearest(own, found).filter(|(p, _)| distance(own, *p) <= beside(pitch))?;
    Some(if index == 0 {
        [own, there]
    } else {
        [there, own]
    })
}
