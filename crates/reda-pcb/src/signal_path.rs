//! Signal Paths on the board: what a path's ends and hops
//! resolve to, when it is broken or incomplete, the search for the hops between two ends,
//! and the default name.
//!
//! - **Ends and hops are held by identity:** a Pad by its Component (Footprint instance)
//!   and Pad number, a Via by UUID. A Pad number may name several Pads of a Footprint;
//!   they are one end, on the Net of the first that has one.
//! - **Broken:** an end Pad or a hop Component gone, an end Via deleted, or a hop's two
//!   Pads on one Net ([`breaks`]). A broken path is kept as it is.
//! - **Incomplete:** some stretch between its ends and hops is not joined by copper yet
//!   ([`incomplete`]).
//! - **The search** ([`routes`]) crosses two-Pad Components from one Pad to the other, and
//!   resistor packs from a Pad to the Pad facing it across the body. It never passes
//!   through a power Net ([`power_nets`]): one a Power Port names, or one with a Zone.
//! - **Proposals between Components** ([`candidates`]): every path from a source
//!   Component's Pads to its destinations' Pads, for `pcb.signal_path.candidates`.

use std::collections::{BTreeMap, BTreeSet};

use reda_model::geom::{Nm, Point};
use reda_model::{
    FootprintInstance, Hop, PadKind, PathEnd, PcbDocument, Project, SignalPath, Uuid,
};
use schemars::JsonSchema;
use serde::Serialize;

use crate::{Copper, Item};

mod candidates;
pub mod list;

pub use candidates::{
    AnyDepth, Between, Candidate, Depth, candidates, check_between, matching_nets,
};

/// The search depth `pcb.signal_path.search_depth` starts at.
pub const DEFAULT_SEARCH_DEPTH: u32 = 2;

/// The Designator prefixes of a resistor pack: a Component with one of these whose Pads
/// stand in two facing rows is crossed from a Pad to the Pad facing it.
pub const PACK_PREFIXES: [&str; 5] = ["R", "RN", "RA", "RP", "RM"];

/// How far apart two Pad positions may be and still count as one row or one place.
const SAME_PLACE: Nm = Nm(1_000);

/// One end of a path: its start or its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Which {
    Start,
    End,
}

/// One reason a path is broken.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Break {
    /// An end Pad's Component is gone, or has no Pad of that number.
    EndPadGone { end: Which },
    /// An end Via was deleted.
    EndViaGone { end: Which },
    /// A hop's Component is gone.
    HopComponentGone { hop: usize },
    /// A hop's Component has no Pad of one of its numbers.
    HopPadGone { hop: usize, pad: String },
    /// A hop's two Pads are on one Net (or both on none).
    HopOneNet { hop: usize },
}

impl Break {
    /// The reason in words, naming the end or hop.
    pub fn describe(&self, pcb: &PcbDocument, path: &SignalPath) -> String {
        let end_name = |which: &Which| match which {
            Which::Start => "start",
            Which::End => "end",
        };
        let hop_name = |hop: usize| {
            path.hops
                .get(hop)
                .and_then(|h| pcb.footprint(h.component))
                .map_or_else(|| format!("hop {}", hop + 1), |f| f.designator.clone())
        };
        match self {
            Break::EndPadGone { end } => format!("its {} Pad is gone", end_name(end)),
            Break::EndViaGone { end } => format!("its {} Via was deleted", end_name(end)),
            Break::HopComponentGone { hop } => {
                format!("the Component of hop {} is gone", hop + 1)
            }
            Break::HopPadGone { hop, pad } => {
                format!("{} has no Pad {pad}", hop_name(*hop))
            }
            Break::HopOneNet { hop } => format!("both Pads of {} are on one Net", hop_name(*hop)),
        }
    }
}

/// The Pads of Footprint instance `component` numbered `number`, with their Nets, in the
/// copy's order. Empty when the instance or the number is gone.
pub fn pads_numbered(
    pcb: &PcbDocument,
    component: Uuid,
    number: &str,
) -> Vec<(Uuid, Option<Uuid>)> {
    let Some(instance) = pcb.footprint(component) else {
        return Vec::new();
    };
    let Some(copy) = pcb.footprint_copy(instance.footprint) else {
        return Vec::new();
    };
    copy.footprint
        .pads
        .iter()
        .filter(|p| p.number == number)
        .map(|p| (p.uuid, instance.pad_net(p.uuid)))
        .collect()
}

/// The Net of Pad number `number` of `component`: `None` when it is gone, `Some(None)` when
/// it is on no Net.
pub fn pad_net(pcb: &PcbDocument, component: Uuid, number: &str) -> Option<Option<Uuid>> {
    let pads = pads_numbered(pcb, component, number);
    if pads.is_empty() {
        return None;
    }
    Some(pads.iter().find_map(|(_, net)| *net))
}

/// The Net an end is on: `None` when it is gone, `Some(None)` when on no Net.
pub fn end_net(pcb: &PcbDocument, end: &PathEnd) -> Option<Option<Uuid>> {
    match end {
        PathEnd::Pad(p) => pad_net(pcb, p.component, &p.pad),
        PathEnd::Via(v) => pcb.via(v.via).map(|via| via.net),
    }
}

/// Why `path` is broken; empty while it holds.
pub fn breaks(pcb: &PcbDocument, path: &SignalPath) -> Vec<Break> {
    let mut out = Vec::new();
    for (which, end) in [(Which::Start, &path.start), (Which::End, &path.end)] {
        if end_net(pcb, end).is_none() {
            out.push(match end {
                PathEnd::Pad(_) => Break::EndPadGone { end: which },
                PathEnd::Via(_) => Break::EndViaGone { end: which },
            });
        }
    }
    for (i, hop) in path.hops.iter().enumerate() {
        if pcb.footprint(hop.component).is_none() {
            out.push(Break::HopComponentGone { hop: i });
            continue;
        }
        let from = pad_net(pcb, hop.component, &hop.from);
        let to = pad_net(pcb, hop.component, &hop.to);
        for (net, pad) in [(from, &hop.from), (to, &hop.to)] {
            if net.is_none() {
                out.push(Break::HopPadGone {
                    hop: i,
                    pad: pad.clone(),
                });
            }
        }
        if let (Some(a), Some(b)) = (from, to)
            && a == b
        {
            out.push(Break::HopOneNet { hop: i });
        }
    }
    out
}

/// Whether `path` is broken.
pub fn is_broken(pcb: &PcbDocument, path: &SignalPath) -> bool {
    !breaks(pcb, path).is_empty()
}

/// The Nets the path runs on, one per stretch from the start (`hops.len() + 1` of them);
/// `None` where the stretch's Net is unknown (its first end is gone or on no Net).
pub fn nets(pcb: &PcbDocument, path: &SignalPath) -> Vec<Option<Uuid>> {
    let mut out = vec![end_net(pcb, &path.start).flatten()];
    for hop in &path.hops {
        out.push(pad_net(pcb, hop.component, &hop.to).flatten());
    }
    out
}

/// The copper items an end or hop Pad is: every Pad of the number, or the Via.
fn end_items(pcb: &PcbDocument, end: &PathEnd) -> Vec<Item> {
    match end {
        PathEnd::Pad(p) => pad_items(pcb, p.component, &p.pad),
        PathEnd::Via(v) => vec![Item::Via { uuid: v.via }],
    }
}

fn pad_items(pcb: &PcbDocument, component: Uuid, number: &str) -> Vec<Item> {
    pads_numbered(pcb, component, number)
        .into_iter()
        .map(|(pad, _)| Item::Pad {
            footprint: component,
            pad,
        })
        .collect()
}

/// Whether each stretch of `path` (start to the first hop, hop to hop, the last hop to
/// the end) is joined by copper on its Net, in order. Empty for a broken path, which is
/// not judged.
pub fn stretches_joined(copper: &Copper, pcb: &PcbDocument, path: &SignalPath) -> Vec<bool> {
    if is_broken(pcb, path) {
        return Vec::new();
    }
    let mut stops: Vec<Vec<Item>> = vec![end_items(pcb, &path.start)];
    for hop in &path.hops {
        stops.push(pad_items(pcb, hop.component, &hop.from));
        stops.push(pad_items(pcb, hop.component, &hop.to));
    }
    stops.push(end_items(pcb, &path.end));
    let mut islands: BTreeMap<Uuid, Vec<Vec<Item>>> = BTreeMap::new();
    stops
        .chunks(2)
        .map(|pair| {
            let [a, b] = pair else { return true };
            let Some(net) = a.iter().find_map(|i| copper.net(*i)) else {
                return false;
            };
            let islands = islands.entry(net).or_insert_with(|| copper.islands(net));
            islands.iter().any(|island| {
                a.iter().any(|i| island.contains(i)) && b.iter().any(|i| island.contains(i))
            })
        })
        .collect()
}

/// Whether some stretch of `path` is not joined by copper on its Net yet, so its length
/// is an estimate. A broken path is not judged: `false`.
pub fn incomplete(copper: &Copper, pcb: &PcbDocument, path: &SignalPath) -> bool {
    stretches_joined(copper, pcb, path).contains(&false)
}

/// The Nets a search never passes through: those a Power Port names (by name, ignoring
/// case, as Power Ports join Nets) and those with a Zone. A path may still end on one.
pub fn power_nets(project: &Project, pcb: &PcbDocument) -> BTreeSet<Uuid> {
    let names: BTreeSet<String> = project
        .documents()
        .filter_map(|d| project.schematic_sheet(d.uuid))
        .flat_map(|s| s.power_ports())
        .map(|p| p.name.to_lowercase())
        .collect();
    let mut out: BTreeSet<Uuid> = pcb
        .nets()
        .filter(|n| names.contains(&n.name.to_lowercase()))
        .map(|n| n.uuid)
        .collect();
    out.extend(pcb.zones().filter_map(|z| z.net));
    out
}

/// One route the search found: the hops to give `pcb.signal_path.add`, and the Nets it
/// runs on from the start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Route {
    pub hops: Vec<Hop>,
    /// The Nets, one per stretch, by UUID.
    pub nets: Vec<Uuid>,
}

/// A way across a Component: in by one Pad number, out by another, to a Net.
struct Crossing {
    component: Uuid,
    from: String,
    to: String,
    to_net: Uuid,
}

/// The copper Pads of an instance by number (sorted), each with its Net and its position in
/// the Footprint's frame (of the first Pad of the number).
fn numbered_pads(
    pcb: &PcbDocument,
    instance: &FootprintInstance,
) -> BTreeMap<String, (Option<Uuid>, Point)> {
    let mut out: BTreeMap<String, (Option<Uuid>, Point)> = BTreeMap::new();
    let Some(copy) = pcb.footprint_copy(instance.footprint) else {
        return out;
    };
    for pad in copy
        .footprint
        .pads
        .iter()
        .filter(|p| p.kind != PadKind::NonPlated)
    {
        let net = instance.pad_net(pad.uuid);
        let entry = out.entry(pad.number.clone()).or_insert((net, pad.at));
        if entry.0.is_none() {
            entry.0 = net;
        }
    }
    out
}

/// The letters a Designator starts with, such as `RN` of `RN3`.
fn prefix(designator: &str) -> &str {
    let end = designator
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(designator.len());
    &designator[..end]
}

/// One coordinate of a point.
type Coord = fn(&Point) -> Nm;

/// Each Pad number of a resistor pack with the number of the Pad facing it across the
/// body, or `None` when the instance is not one: a pack Designator, four Pads or more, in
/// two rows, each Pad with one facing it.
fn facing_pads(
    instance: &FootprintInstance,
    pads: &BTreeMap<String, (Option<Uuid>, Point)>,
) -> Option<BTreeMap<String, String>> {
    if !PACK_PREFIXES.contains(&prefix(&instance.designator)) || pads.len() < 4 {
        return None;
    }
    let near = |a: Nm, b: Nm| (a.0 - b.0).abs() <= SAME_PLACE.0;
    let rows = |coord: Coord| -> Option<(Nm, Nm)> {
        let mut values: Vec<Nm> = Vec::new();
        for (_, at) in pads.values() {
            let v = coord(at);
            if !values.iter().any(|w| near(*w, v)) {
                values.push(v);
            }
        }
        match values[..] {
            [a, b] => Some((a, b)),
            _ => None,
        }
    };
    let by_y: (Coord, Coord) = (|p| p.y, |p| p.x);
    let by_x: (Coord, Coord) = (|p| p.x, |p| p.y);
    let gap = |(a, b): (Nm, Nm)| (a.0 - b.0).abs();
    // Two rows across one axis; with two on each (a pack of two), the rows lie the wider
    // apart, as a pack's body is crossed by its longer Pads.
    let ((across, along), (a, b)) = match (rows(by_y.0), rows(by_x.0)) {
        (Some(y), Some(x)) if gap(x) > gap(y) => (by_x, x),
        (Some(y), _) => (by_y, y),
        (None, Some(x)) => (by_x, x),
        (None, None) => return None,
    };
    let mut out = BTreeMap::new();
    for (number, (_, at)) in pads {
        let mirrored = a + b - across(at);
        let facing: Vec<&String> = pads
            .iter()
            .filter(|(_, (_, other))| {
                near(across(other), mirrored) && near(along(other), along(at))
            })
            .map(|(n, _)| n)
            .collect();
        let [facing] = facing[..] else {
            return None;
        };
        out.insert(number.clone(), facing.clone());
    }
    Some(out)
}

/// Every way across a series Component the search may take.
fn crossings(pcb: &PcbDocument) -> BTreeMap<Uuid, Vec<Crossing>> {
    let mut by_net: BTreeMap<Uuid, Vec<Crossing>> = BTreeMap::new();
    let mut instances: Vec<&FootprintInstance> = pcb.footprints().collect();
    instances.sort_by(|a, b| natural(&a.designator, &b.designator).then(a.uuid.cmp(&b.uuid)));
    for instance in instances {
        let pads = numbered_pads(pcb, instance);
        let ways: Vec<(String, String)> = if pads.len() == 2 {
            let numbers: Vec<&String> = pads.keys().collect();
            vec![
                (numbers[0].clone(), numbers[1].clone()),
                (numbers[1].clone(), numbers[0].clone()),
            ]
        } else if let Some(facing) = facing_pads(instance, &pads) {
            facing.into_iter().collect()
        } else {
            continue;
        };
        for (from, to) in ways {
            let (Some(from_net), Some(to_net)) = (pads[&from].0, pads[&to].0) else {
                continue;
            };
            if from_net == to_net {
                continue;
            }
            by_net.entry(from_net).or_default().push(Crossing {
                component: instance.uuid,
                from,
                to,
                to_net,
            });
        }
    }
    by_net
}

/// The routes from Net `start` to Net `end` across at most `depth` series Components, never
/// through a Net in `power` (other than the two ends' own) and never twice over one Net or
/// Component, nor across a Component in `avoid` (the ends' own). Fewest hops first, then in
/// Designator order. Two ends on one Net give the route with no hops, alone.
pub fn routes(
    pcb: &PcbDocument,
    power: &BTreeSet<Uuid>,
    (start, end): (Uuid, Uuid),
    depth: u32,
    avoid: &BTreeSet<Uuid>,
) -> Vec<Route> {
    let reach = Reach {
        crossings: &crossings(pcb),
        power,
        targets: &BTreeSet::from([end]),
        depth: depth as usize,
    };
    reach.from(start, avoid)
}

/// A search from one Net to any of several: what it may cross and where it may stop.
struct Reach<'a> {
    crossings: &'a BTreeMap<Uuid, Vec<Crossing>>,
    /// Nets never passed through; a route may still stop on one that is a target.
    power: &'a BTreeSet<Uuid>,
    targets: &'a BTreeSet<Uuid>,
    /// The most series Components a route crosses.
    depth: usize,
}

impl Reach<'_> {
    /// The routes from Net `start` to each target, fewest hops first, then in Designator
    /// order. A target on `start` itself has the route with no hops and no other.
    fn from(&self, start: Uuid, avoid: &BTreeSet<Uuid>) -> Vec<Route> {
        let mut out = Vec::new();
        if self.targets.contains(&start) {
            out.push(Route {
                hops: Vec::new(),
                nets: vec![start],
            });
        }
        let mut hops: Vec<Hop> = Vec::new();
        let mut nets = vec![start];
        let mut used: BTreeSet<Uuid> = avoid.clone();
        self.walk((&mut hops, &mut nets, &mut used), &mut out);
        out.sort_by_key(|r| r.hops.len());
        out
    }

    fn walk(
        &self,
        (hops, nets, used): (&mut Vec<Hop>, &mut Vec<Uuid>, &mut BTreeSet<Uuid>),
        out: &mut Vec<Route>,
    ) {
        if hops.len() >= self.depth {
            return;
        }
        let here = *nets.last().expect("a route starts on a Net");
        if hops.is_empty() && self.targets.contains(&here) && self.targets.len() == 1 {
            // The one target is where the route starts: only the route with no hops.
            return;
        }
        for way in self.crossings.get(&here).into_iter().flatten() {
            if used.contains(&way.component) || nets.contains(&way.to_net) {
                continue;
            }
            let target = self.targets.contains(&way.to_net);
            let power = self.power.contains(&way.to_net);
            if power && !target {
                continue;
            }
            hops.push(Hop {
                component: way.component,
                from: way.from.clone(),
                to: way.to.clone(),
            });
            nets.push(way.to_net);
            used.insert(way.component);
            if target {
                out.push(Route {
                    hops: hops.clone(),
                    nets: nets.clone(),
                });
            }
            // A route ends at a power Net, and with one target, at the target.
            let ends_here = power || (target && self.targets.len() == 1);
            if !ends_here {
                self.walk((hops, nets, used), out);
            }
            used.remove(&way.component);
            nets.pop();
            hops.pop();
        }
    }
}

/// The routes between two ends on Nets `nets` (start, end), as `pcb.signal_path.add`
/// searches: never through a power Net, nor across a Component that holds a Pad end.
pub fn search(
    project: &Project,
    pcb: &PcbDocument,
    (start, end): (&PathEnd, &PathEnd),
    nets: (Uuid, Uuid),
    depth: u32,
) -> Vec<Route> {
    let avoid: BTreeSet<Uuid> = [start, end]
        .into_iter()
        .filter_map(|e| match e {
            PathEnd::Pad(p) => Some(p.component),
            PathEnd::Via(_) => None,
        })
        .collect();
    routes(pcb, &power_nets(project, pcb), nets, depth, &avoid)
}

/// `a` against `b` with digit runs compared as numbers, so R2 sorts before R10.
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let key = |s: &str| -> Vec<(String, u64)> {
        let mut out = Vec::new();
        let mut text = String::new();
        let mut digits = String::new();
        for c in s.chars() {
            if c.is_ascii_digit() {
                digits.push(c);
            } else {
                if !digits.is_empty() {
                    out.push((
                        std::mem::take(&mut text),
                        digits.parse().unwrap_or(u64::MAX),
                    ));
                    digits.clear();
                }
                text.push(c);
            }
        }
        out.push((text, digits.parse().unwrap_or(0)));
        out
    };
    key(a).cmp(&key(b))
}

/// The name a new path gets: `<StartNet>_<EndNet>`, or `<Net>` on one Net, with `_2`,
/// `_3`, … added when a path has the name.
pub fn default_name(pcb: &PcbDocument, start: Uuid, end: Uuid, taken: &BTreeSet<String>) -> String {
    let name = |net: Uuid| pcb.net(net).map_or("", |n| n.name.as_str());
    let base = if start == end {
        name(start).to_owned()
    } else {
        format!("{}_{}", name(start), name(end))
    };
    let free = |n: &str| pcb.signal_path_named(n).is_none() && !taken.contains(n);
    if free(&base) {
        return base;
    }
    (2..)
        .map(|i| format!("{base}_{i}"))
        .find(|n| free(n))
        .expect("some number is free")
}
