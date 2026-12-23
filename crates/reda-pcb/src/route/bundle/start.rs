//! Where a Bundle starts and ends:
//! one Pad, Via or free Track end per Net on the active Layer, and the targets
//! an auto-terminate ends on.

use reda_model::geom::Point;
use reda_model::{PcbDocument, Uuid};
use schemars::JsonSchema;
use serde::Serialize;

use super::super::pair::start::{distance, ends_of, free_end, kind_of, on_end};
use crate::copper::{Copper, Item};
pub use crate::route::pair::StartKind;

/// One Track's start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BundleStart {
    pub net: Uuid,
    /// Where the Track starts: the Pad's or Via's centre, or the Track end.
    pub at: Point,
    /// The copper started on (a Footprint Pad's Footprint instance).
    pub object: Uuid,
    pub kind: StartKind,
}

/// Why a start is refused. Each gives a status note; the other starts go ahead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// Nothing to start on: free space, or copper that is no start (the middle of a
    /// Track, a Track end that joins other copper).
    FreeSpace,
    /// The copper is on no Net.
    NoNet,
    /// A start on this Net is taken already: one start per Net.
    SameNet,
    /// The copper is only on another Layer: every start must reach the active one.
    OtherLayer,
}

/// The start a click at `at` makes on `layer`: a Pad first, then a Via, then a free
/// Track end under it. Copper of those kinds only on another copper Layer is refused as
/// [`Refusal::OtherLayer`].
pub fn start_at(
    pcb: &PcbDocument,
    copper: &Copper,
    layer: Uuid,
    at: Point,
) -> Result<BundleStart, Refusal> {
    let under = |layer: Uuid| -> Option<Item> {
        copper
            .items_at(layer, at)
            .into_iter()
            .filter(|i| kind_of(*i).is_some())
            .min_by_key(|i| match i {
                Item::Pad { .. } | Item::FreePad { .. } => 0,
                Item::Via { .. } => 1,
                _ => 2,
            })
    };
    match under(layer) {
        Some(item) => start_of(pcb, copper, layer, item, Some(at)),
        None if pcb
            .copper_layers()
            .map(|l| l.uuid)
            .any(|l| l != layer && under(l).is_some()) =>
        {
            Err(Refusal::OtherLayer)
        }
        None => Err(Refusal::FreeSpace),
    }
}

/// The start `item` makes on `layer`: a Pad's or Via's centre, or a Track's free end, the
/// one whose cap the click `near` is on (a click elsewhere on it starts nothing), or with
/// no click its free end. A Track end that joins other copper of its Net is no start.
pub fn start_of(
    pcb: &PcbDocument,
    copper: &Copper,
    layer: Uuid,
    item: Item,
    near: Option<Point>,
) -> Result<BundleStart, Refusal> {
    let kind = kind_of(item).ok_or(Refusal::FreeSpace)?;
    let net = copper.net(item);
    let at = match item {
        Item::Track { uuid } => {
            let track = pcb.track(uuid).ok_or(Refusal::FreeSpace)?;
            if track.layer != layer {
                return Err(Refusal::OtherLayer);
            }
            let (from, to) = track.geometry.ends();
            let free = |e: Point| free_end(copper, item, layer, e);
            match near {
                // A click starts on the end whose round cap it is on.
                Some(click) => [from, to]
                    .into_iter()
                    .filter(|&e| on_end(track.width, e, click))
                    .min_by(|a, b| distance(*a, click).total_cmp(&distance(*b, click)))
                    .filter(|&e| free(e))
                    .ok_or(Refusal::FreeSpace)?,
                // A selected Track starts on its free end.
                None => [to, from]
                    .into_iter()
                    .find(|&e| free(e))
                    .ok_or(Refusal::FreeSpace)?,
            }
        }
        _ => {
            let at = *copper.anchors(item).first().ok_or(Refusal::FreeSpace)?;
            if !copper.items_at(layer, at).contains(&item) {
                return Err(Refusal::OtherLayer);
            }
            at
        }
    };
    let net = net.ok_or(Refusal::NoNet)?;
    Ok(BundleStart {
        net,
        at,
        object: item.object(),
        kind,
    })
}

/// Adds `start` to `starts` unless a start on its Net is there already.
pub fn add(starts: &mut Vec<BundleStart>, start: BundleStart) -> Result<(), Refusal> {
    if starts.iter().any(|s| s.net == start.net) {
        return Err(Refusal::SameNet);
    }
    starts.push(start);
    Ok(())
}

/// The starts a box from `a` to `b` takes on `layer`: every Pad, Via and free Track end
/// inside it, nearest `a` first, one per Net. What can't start is refused, each with
/// why.
pub fn starts_in(
    pcb: &PcbDocument,
    copper: &Copper,
    layer: Uuid,
    (a, b): (Point, Point),
) -> (Vec<BundleStart>, Vec<Refusal>) {
    let (lo, hi) = (
        Point::new(a.x.min(b.x), a.y.min(b.y)),
        Point::new(a.x.max(b.x), a.y.max(b.y)),
    );
    let inside = |p: Point| p.x >= lo.x && p.x <= hi.x && p.y >= lo.y && p.y <= hi.y;
    let mut found: Vec<(Item, Point)> = Vec::new();
    for item in copper.items() {
        if kind_of(item).is_none() {
            continue;
        }
        let points: Vec<Point> = match item {
            Item::Track { uuid } => pcb.track(uuid).map_or_else(Vec::new, |t| {
                let (from, to) = t.geometry.ends();
                vec![from, to]
            }),
            _ => copper.anchors(item).first().copied().into_iter().collect(),
        };
        for p in points.into_iter().filter(|&p| inside(p)) {
            if let Item::Track { uuid } = item {
                // Only a free end on the Layer; the middle of a route is no start.
                let on = pcb.track(uuid).is_some_and(|t| t.layer == layer);
                if !(on && free_end(copper, item, layer, p)) {
                    continue;
                }
            }
            found.push((item, p));
        }
    }
    found.sort_by(|x, y| distance(a, x.1).total_cmp(&distance(a, y.1)));
    found.dedup();
    let mut starts = Vec::new();
    let mut refused = Vec::new();
    for (item, p) in found {
        match start_of(pcb, copper, layer, item, Some(p)).and_then(|s| add(&mut starts, s)) {
            Ok(()) => {}
            Err(r) => refused.push(r),
        }
    }
    (starts, refused)
}

/// How near the next Net's target must lie to the one before it in the Bundle's order
/// for the two to count as beside each other: four times the distance between their
/// Tracks, and at least 3 mm.
pub fn beside(pitch: f64) -> f64 {
    (4.0 * pitch).max(3_000_000.0)
}

/// The targets an auto-terminate ends on, one per Track (in `starts`' order): when the
/// cursor at `at` is on a Pad, Via or free Track end on `layer` of one Track's Net (none
/// of the start points), and, going out from that Track across the Bundle's `order`
/// both ways, every next Net has such a target beside the one before (`pitch(a, b)`
/// being the distance between the Tracks of `a` and `b`).
pub fn targets_at(
    copper: &Copper,
    pcb: &PcbDocument,
    (starts, order): (&[BundleStart], &[usize]),
    layer: Uuid,
    at: Point,
    pitch: impl Fn(usize, usize) -> f64,
) -> Option<Vec<Point>> {
    let started = |p: Point| starts.iter().any(|s| s.at == p);
    let mut items: Vec<Item> = copper
        .items_at(layer, at)
        .into_iter()
        .filter(|i| kind_of(*i).is_some())
        .filter(|i| {
            copper
                .net(*i)
                .is_some_and(|n| starts.iter().any(|s| s.net == n))
        })
        .collect();
    items.sort_by_key(|i| matches!(i, Item::Track { .. }));
    let item = *items.first()?;
    let net = copper.net(item)?;
    let own = match item {
        Item::Track { uuid } => {
            let track = pcb.track(uuid)?;
            let (from, to) = track.geometry.ends();
            [from, to]
                .into_iter()
                .find(|&e| on_end(track.width, e, at) && free_end(copper, item, layer, e))?
        }
        _ => copper.anchors(item)[0],
    };
    if started(own) {
        return None;
    }
    let first = starts.iter().position(|s| s.net == net)?;
    let place = order.iter().position(|&t| t == first)?;
    let mut out: Vec<Option<Point>> = vec![None; starts.len()];
    out[first] = Some(own);
    for way in [1isize, -1] {
        let (mut before, mut from) = (first, own);
        let mut i = place as isize + way;
        while i >= 0 && (i as usize) < order.len() {
            let t = order[i as usize];
            let found: Vec<Point> = [StartKind::Pad, StartKind::Via, StartKind::TrackEnd]
                .into_iter()
                .flat_map(|kind| ends_of(copper, starts[t].net, layer, kind))
                .map(|(p, _)| p)
                .filter(|&p| !started(p))
                .collect();
            let next = found
                .into_iter()
                .min_by(|a, b| distance(from, *a).total_cmp(&distance(from, *b)))
                .filter(|&p| distance(from, p) <= beside(pitch(before, t)))?;
            out[t] = Some(next);
            (before, from) = (t, next);
            i += way;
        }
    }
    out.into_iter().collect()
}
