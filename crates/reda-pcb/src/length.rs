//! Routed Length, Signal Length and delay of a Signal Path, a Net and a Differential Pair.
//! Every
//! reader (`pcb.length.report`, the Properties card, later the gauge, the navigator, the
//! Matched Groups page and the report file) takes its figures from [`Meter`].
//!
//! - **Routed Length** sums Track and arc segments as placed. A Net's is all of its
//!   Tracks; a Signal Path's is the Tracks its route runs along, with the doubled Tracks
//!   and the wiggles inside its end Pads that the route lies over.
//! - **Signal Length** follows the centreline of the shortest route between the ends,
//!   measured to each end Pad's centre, so overlaps and wiggles inside Pads drop out. It
//!   adds the used span of every Via (or plated Pad) the route changes Layer through, and
//!   any unrouted remainder as Manhattan distance. A hop adds nothing: each stretch ends
//!   at the hop Pad's centre. A path that ends at a Via is measured to its centre on the
//!   Layer the copper arrives on and adds no height there.
//! - **Delay** is each piece's length times its delay per length: a Track's from the
//!   profile row of the Impedance Profile its Net's record names, else the Layer's
//!   default; a Via span's from the Dielectrics it crosses; an unrouted stretch's from the
//!   default of the Layer the routed end beside it is on. Nothing is typed.
//! - **In-package length and delay** (`package_length`, `package_delay` on a placed Pad)
//!   count at the two end Pads of a Signal Path, or both Pads of a two-Pad Net: Signal
//!   Length adds the length and delay adds the delay, with no conversion between them.
//!   A hop Pad, a Pad passed through and a Via end add nothing; Routed Length never does.
//! - **Incomplete**: some stretch is not joined by copper yet, so the Signal Length holds
//!   an estimate. **Broken** paths are not measured. A Net with more than two Pads has no
//!   Signal Length, and a pair is the average of its two Nets.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use reda_model::geom::{Nm, Point};
use reda_model::{DiffPair, Package, PcbDocument, RuleKind, SignalPath, Track, Uuid, Via};
use schemars::JsonSchema;
use serde::Serialize;

use crate::impedance::rules::control;
use crate::placed::{placed_free_pad, placed_pads};
use crate::rules::place::Areas;
use crate::signal_path::{is_broken, nets, pads_numbered, stretches_joined};
use crate::{Copper, Item};

pub mod gauge;
mod graph;
pub(crate) mod join;
pub mod report;
pub mod rules;
pub(crate) mod stack;

use graph::{Anchor, Costs, Graph, Route};
use stack::Heights;

/// One measured thing's figures. Lengths are in nm and delay in fs, unrounded.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Lengths {
    /// `None` for a broken path.
    pub routed: Option<f64>,
    /// `None` for a broken path and for a Net with more than two Pads.
    pub signal: Option<f64>,
    /// `None` where there is no Signal Length or a speed is unknown (a Layer whose
    /// default cannot be solved, such as one with no Reference Layer).
    pub delay: Option<f64>,
    /// Some stretch is not joined by copper: the Signal Length and delay hold a Manhattan
    /// estimate.
    pub incomplete: bool,
    /// The part of the Signal Length that is the Manhattan estimate of unrouted
    /// stretches, nm.
    pub unrouted: f64,
    pub broken: bool,
    /// The Net has more than two Pads, so it has no Signal Length.
    pub more_than_two_pads: bool,
    /// The Net has one Pad or none, so it has no Signal Length.
    pub fewer_than_two_pads: bool,
}

/// Measures lengths on one board. Build one per question; it caches each Net's graph.
/// It reads the copper of the Nets it measures alone, so its cost doesn't grow with the
/// rest of the board.
pub struct Meter<'a> {
    pcb: &'a PcbDocument,
    copper: &'a Copper,
    heights: Heights,
    areas: Areas,
    /// Each copper Layer's default delay per length, fs per mm: the Stackup's, else the
    /// bulk speed beside it.
    defaults: BTreeMap<Uuid, Option<u64>>,
    /// The Pads and Vias of the Nets measured so far.
    anchors: RefCell<BTreeMap<Uuid, Rc<Vec<Anchor>>>>,
    /// The Pads of the Footprints read so far, by Net: a Footprint on many Nets is placed
    /// once.
    pads: RefCell<BTreeMap<Uuid, Rc<PadsByNet>>>,
    graphs: RefCell<BTreeMap<Uuid, Rc<Graph>>>,
    speeds: RefCell<BTreeMap<SpeedKey, Option<u64>>>,
    /// The ends of a route in flight, by Net (one for a Track, one per Net for a pair):
    /// an unrouted stretch from the copper it ends leaves from there ([`Meter::with_head`]).
    heads: Vec<(Uuid, Point)>,
}

/// A Footprint's Pads by Net, each Net's in the copy's order: the Pad and where it is.
type PadsByNet = BTreeMap<Uuid, Vec<(Uuid, Point)>>;

/// A Track speed's Net, Layer and the Rule Areas it lies in.
type SpeedKey = (Uuid, Uuid, Vec<Uuid>);

/// A Net's costs as the graph asks for them.
struct NetCosts<'m, 'a> {
    meter: &'m Meter<'a>,
    net: Uuid,
}

/// fs per mm to fs per nm.
fn per_nm(fs_per_mm: u64) -> f64 {
    fs_per_mm as f64 / 1e6
}

impl Costs for NetCosts<'_, '_> {
    fn track(&self, layer: Uuid, at: Point) -> Option<f64> {
        let m = self.meter;
        let areas = m.areas.at(at);
        let key = (self.net, layer, areas);
        if let Some(s) = m.speeds.borrow().get(&key) {
            return s.map(per_nm);
        }
        let speed = control(m.pcb, Some(self.net), layer, &key.2)
            .and_then(|c| c.figures())
            .map(|f| f.delay)
            .or_else(|| m.defaults.get(&layer).copied().flatten());
        m.speeds.borrow_mut().insert(key, speed);
        speed.map(per_nm)
    }

    fn default(&self, layer: Uuid) -> Option<f64> {
        self.meter
            .defaults
            .get(&layer)
            .copied()
            .flatten()
            .map(per_nm)
    }

    fn span(&self, a: Uuid, b: Uuid) -> Option<(f64, f64)> {
        self.meter.heights.span(a, b)
    }
}

impl<'a> Meter<'a> {
    pub fn new(pcb: &'a PcbDocument, copper: &'a Copper) -> Meter<'a> {
        let heights = Heights::of(pcb);
        let info = pcb.stackup().info();
        // The solved Layer default, or the bulk speed beside a Layer none can be solved
        // for, such as on a board with one copper Layer, so delay is not left blank.
        let defaults = crate::impedance::layers(pcb, &info)
            .into_iter()
            .map(|l| {
                (
                    l.layer,
                    l.z0.map(|z| z.delay).or_else(|| heights.bulk(l.layer)),
                )
            })
            .collect();
        Meter {
            pcb,
            copper,
            heights,
            areas: Areas::named_by(pcb, &[RuleKind::TrackWidth, RuleKind::DiffPair]),
            defaults,
            anchors: RefCell::new(BTreeMap::new()),
            pads: RefCell::new(BTreeMap::new()),
            graphs: RefCell::new(BTreeMap::new()),
            speeds: RefCell::new(BTreeMap::new()),
            heads: Vec::new(),
        }
    }

    /// Measures with a route in flight whose end on each listed Net is at its point (a
    /// Track's one Net, or both Nets of a pair): the unrouted remainder from the copper
    /// the route is part of is the Manhattan distance from that end, so the figure is the
    /// length routed plus the distance left, even
    /// where another point of that copper is as near the target.
    pub fn with_head(mut self, heads: &[(Uuid, Point)]) -> Meter<'a> {
        self.heads = heads.to_vec();
        self.graphs.borrow_mut().clear();
        self
    }

    /// The Tracks of `net`, in UUID order.
    pub(crate) fn tracks(&self, net: Uuid) -> impl Iterator<Item = &'a Track> + use<'a> {
        self.copper.net_tracks(self.pcb, net)
    }

    /// The Pads of `net` by Footprint, then its Free Pads, then its Vias.
    fn anchors(&self, net: Uuid) -> Rc<Vec<Anchor>> {
        if let Some(a) = self.anchors.borrow().get(&net) {
            return a.clone();
        }
        let layers_of = |item: Item| {
            let mut layers: Vec<Uuid> = self
                .copper
                .item_pieces(item)
                .into_iter()
                .map(|(l, _)| l)
                .collect();
            layers.sort();
            layers.dedup();
            self.heights.order(&mut layers);
            layers
        };
        let (mut footprints, mut free) = (BTreeSet::new(), Vec::new());
        for item in self.copper.net_items(net) {
            match item {
                Item::Pad { footprint, .. } => {
                    footprints.insert(footprint);
                }
                Item::FreePad { uuid } => free.extend(self.pcb.free_pad(uuid)),
                _ => {}
            }
        }
        let mut anchors = Vec::new();
        for footprint in footprints {
            let pads = self.footprint_pads(footprint);
            for &(pad, at) in pads.get(&net).into_iter().flatten() {
                let item = Item::Pad { footprint, pad };
                anchors.push(Anchor {
                    item,
                    at,
                    layers: layers_of(item),
                });
            }
        }
        anchors.extend(free.into_iter().map(|pad| {
            let item = Item::FreePad { uuid: pad.uuid };
            Anchor {
                item,
                at: placed_free_pad(pad).at,
                layers: layers_of(item),
            }
        }));
        anchors.extend(self.copper.net_vias(self.pcb, net).map(|via| Anchor {
            item: Item::Via { uuid: via.uuid },
            at: via.at,
            layers: via_layers(&self.heights, via),
        }));
        let anchors = Rc::new(anchors);
        self.anchors.borrow_mut().insert(net, anchors.clone());
        anchors
    }

    fn footprint_pads(&self, footprint: Uuid) -> Rc<PadsByNet> {
        if let Some(p) = self.pads.borrow().get(&footprint) {
            return p.clone();
        }
        let mut pads = PadsByNet::new();
        if let Some(instance) = self.pcb.footprint(footprint) {
            for pad in placed_pads(self.pcb, instance) {
                if let Some(net) = pad.net {
                    pads.entry(net).or_default().push((pad.pad, pad.at));
                }
            }
        }
        let pads = Rc::new(pads);
        self.pads.borrow_mut().insert(footprint, pads.clone());
        pads
    }

    fn graph(&self, net: Uuid) -> Rc<Graph> {
        if let Some(g) = self.graphs.borrow().get(&net) {
            return g.clone();
        }
        let tracks: Vec<&Track> = self.tracks(net).collect();
        let anchors = self.anchors(net);
        let costs = NetCosts { meter: self, net };
        let head = self
            .heads
            .iter()
            .find(|(n, _)| *n == net)
            .map(|(_, at)| [at.x.0 as f64, at.y.0 as f64]);
        let g = Rc::new(Graph::build(self.copper, &tracks, &anchors, head, &costs));
        self.graphs.borrow_mut().insert(net, g.clone());
        g
    }

    /// The shortest route on `net` between two stops.
    fn stretch(&self, net: Uuid, from: &[Item], to: &[Item]) -> Option<Route> {
        let costs = NetCosts { meter: self, net };
        self.graph(net).route(from, to, &costs)
    }

    /// A Signal Path's figures: its stretches added up. A broken path has none.
    pub fn signal_path(&self, path: &SignalPath) -> Lengths {
        if is_broken(self.pcb, path) {
            return Lengths {
                broken: true,
                ..Lengths::default()
            };
        }
        let mut stops: Vec<Vec<Item>> = vec![end_items(self.pcb, &path.start)];
        for hop in &path.hops {
            stops.push(pad_items(self.pcb, hop.component, &hop.from));
            stops.push(pad_items(self.pcb, hop.component, &hop.to));
        }
        stops.push(end_items(self.pcb, &path.end));
        let mut out = Lengths {
            routed: Some(0.0),
            signal: Some(0.0),
            delay: Some(0.0),
            incomplete: stretches_joined(self.copper, self.pcb, path).contains(&false),
            ..Lengths::default()
        };
        for (pair, net) in stops.chunks(2).zip(nets(self.pcb, path)) {
            let [a, b] = pair else { continue };
            let route = net.and_then(|net| self.stretch(net, a, b));
            add(&mut out, route);
        }
        let ends = [&stops[0], &stops[stops.len() - 1]];
        add_package(&mut out, ends.map(|e| self.end_package(e)));
        out
    }

    /// A Net's figures: all its Tracks as Routed Length, and with exactly two Pads the
    /// route between them.
    pub fn net(&self, net: Uuid) -> Lengths {
        let routed = self.tracks(net).map(|t| t.geometry.length()).sum();
        let ends = self.pad_ends(net);
        let pads: BTreeSet<Item> = ends.iter().flatten().copied().collect();
        let islands = self
            .copper
            .islands(net)
            .into_iter()
            .filter(|island| island.iter().any(|i| pads.contains(i)))
            .count();
        let mut out = Lengths {
            routed: Some(routed),
            incomplete: islands > 1,
            more_than_two_pads: ends.len() > 2,
            fewer_than_two_pads: ends.len() < 2,
            ..Lengths::default()
        };
        if let [a, b] = &ends[..] {
            let route = self.stretch(net, a, b);
            out.signal = route.as_ref().map(|r| r.signal);
            out.unrouted = route.as_ref().map_or(0.0, |r| r.unrouted);
            out.delay = route.and_then(|r| r.delay);
            add_package(&mut out, [a, b].map(|e| self.end_package(e)));
        }
        out
    }

    /// A Differential Pair's figures: the average of its two Nets'.
    pub fn diff_pair(&self, pair: &DiffPair) -> Lengths {
        let (p, n) = (self.net(pair.positive), self.net(pair.negative));
        let mean = |a: Option<f64>, b: Option<f64>| a.zip(b).map(|(a, b)| (a + b) / 2.0);
        Lengths {
            routed: mean(p.routed, n.routed),
            signal: mean(p.signal, n.signal),
            delay: mean(p.delay, n.delay),
            incomplete: p.incomplete || n.incomplete,
            unrouted: (p.unrouted + n.unrouted) / 2.0,
            broken: false,
            more_than_two_pads: p.more_than_two_pads || n.more_than_two_pads,
            fewer_than_two_pads: p.fewer_than_two_pads || n.fewer_than_two_pads,
        }
    }

    /// The in-package values of an end: each value from the first of its Pads, by Pad
    /// UUID, that has one. A Via or Free Pad end has none.
    fn end_package(&self, items: &[Item]) -> Package {
        let mut out = Package::default();
        let mut pads: Vec<(Uuid, Uuid)> = (items.iter())
            .filter_map(|i| match *i {
                Item::Pad { footprint, pad } => Some((pad, footprint)),
                _ => None,
            })
            .collect();
        pads.sort();
        for (pad, footprint) in pads {
            let Some(entry) = self.pcb.footprint(footprint).and_then(|f| f.pad_entry(pad)) else {
                continue;
            };
            let p = entry.package();
            out.length = out.length.or(p.length);
            out.delay = out.delay.or(p.delay);
        }
        out
    }

    /// The end Pads of `member` that in-package values count at, each a Footprint's Pads
    /// of one number: a Signal Path's Pad ends, the two of a two-Pad Net, and those of
    /// both Nets of a pair. A broken path has none.
    pub fn package_ends(&self, member: Member) -> Vec<PackageEnd> {
        let ends: Vec<Vec<Item>> = match member.kind {
            MemberKind::Net => self.two_ends(member.id),
            MemberKind::DiffPair => match self.pcb.diff_pair(member.id) {
                Some(pair) => [pair.positive, pair.negative]
                    .into_iter()
                    .flat_map(|net| self.two_ends(net))
                    .collect(),
                None => Vec::new(),
            },
            MemberKind::SignalPath => match self.pcb.signal_path(member.id) {
                Some(path) if !is_broken(self.pcb, path) => [&path.start, &path.end]
                    .into_iter()
                    .map(|end| end_items(self.pcb, end))
                    .collect(),
                _ => Vec::new(),
            },
        };
        ends.into_iter()
            .filter_map(|items| {
                let Some(Item::Pad { footprint, pad }) = items.first().copied() else {
                    return None;
                };
                let number = self.pad_number(footprint, pad);
                Some(PackageEnd {
                    footprint,
                    number,
                    package: self.end_package(&items),
                })
            })
            .collect()
    }

    /// The two ends of a two-Pad Net; none for any other Net.
    fn two_ends(&self, net: Uuid) -> Vec<Vec<Item>> {
        let ends = self.pad_ends(net);
        if ends.len() == 2 { ends } else { Vec::new() }
    }

    fn pad_number(&self, footprint: Uuid, pad: Uuid) -> String {
        self.pcb
            .footprint(footprint)
            .and_then(|f| self.pcb.footprint_copy(f.footprint))
            .and_then(|c| c.footprint.pads.iter().find(|p| p.uuid == pad))
            .map(|p| p.number.clone())
            .unwrap_or_default()
    }

    /// The Pads of `net` as ends: a Footprint's Pads of one number are one end; each
    /// Free Pad is one.
    fn pad_ends(&self, net: Uuid) -> Vec<Vec<Item>> {
        let mut by_number: BTreeMap<(Uuid, String), Vec<Item>> = BTreeMap::new();
        let mut free = Vec::new();
        for anchor in self.anchors(net).iter() {
            if anchor.layers.is_empty() {
                continue;
            }
            match anchor.item {
                Item::Pad { footprint, pad } => {
                    let number = self.pad_number(footprint, pad);
                    by_number
                        .entry((footprint, number))
                        .or_default()
                        .push(anchor.item);
                }
                Item::FreePad { .. } => free.push(vec![anchor.item]),
                _ => {}
            }
        }
        by_number.into_values().chain(free).collect()
    }
}

/// Adds one stretch's route to the running figures; no route leaves no Signal Length.
fn add(out: &mut Lengths, route: Option<Route>) {
    match route {
        Some(r) => {
            out.routed = out.routed.map(|x| x + r.routed);
            out.signal = out.signal.map(|x| x + r.signal);
            out.unrouted += r.unrouted;
            out.delay = out.delay.zip(r.delay).map(|(a, b)| a + b);
        }
        None => {
            out.signal = None;
            out.delay = None;
        }
    }
}

/// Adds the in-package values of a member's two ends: the length to the Signal Length,
/// the delay to the delay. Nothing is added where there is no Signal Length or delay.
fn add_package(out: &mut Lengths, ends: [Package; 2]) {
    for end in ends {
        if let Some(length) = end.length {
            out.signal = out.signal.map(|s| s + length.0 as f64);
        }
        if let Some(delay) = end.delay {
            out.delay = out.delay.map(|d| d + delay as f64);
        }
    }
}

/// An end of a member at a Footprint's Pads of one number, with the in-package values
/// that count there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageEnd {
    /// The Footprint instance.
    pub footprint: Uuid,
    /// The Pad number.
    pub number: String,
    pub package: Package,
}

fn via_layers(heights: &Heights, via: &Via) -> Vec<Uuid> {
    heights.between(via.span.from, via.span.to)
}

fn end_items(pcb: &PcbDocument, end: &reda_model::PathEnd) -> Vec<Item> {
    match end {
        reda_model::PathEnd::Pad(p) => pad_items(pcb, p.component, &p.pad),
        reda_model::PathEnd::Via(v) => vec![Item::Via { uuid: v.via }],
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

/// What `pcb.length.report` measures and a Matched Group lists, by kind and UUID.
pub use reda_model::{Member, MemberKind};

/// Why a member has no Signal Length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Unmeasured {
    /// A broken Signal Path: no lengths at all.
    Broken,
    /// A Net (or a pair's Net) with more than two Pads keeps only its Routed Length; a
    /// Signal Path between two of its Pads has a Signal Length.
    MoreThanTwoPads,
    /// A Net (or a pair's Net) with one Pad or none: nothing to measure between.
    FewerThanTwoPads,
}

/// One member's figures, as `pcb.length.report` returns them.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MemberLengths {
    pub kind: MemberKind,
    pub id: Uuid,
    pub name: String,
    /// Routed Length in nm: the Tracks as placed. Left out for a broken path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routed_length: Option<Nm>,
    /// Signal Length in nm: what rules and tuning use. Left out where `unmeasured` says
    /// why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal_length: Option<Nm>,
    /// Delay in whole fs. Left out with the Signal Length, and where a Layer's default
    /// speed cannot be solved (a Layer with no Reference Layer).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay: Option<u64>,
    /// Some stretch is unrouted: the Signal Length and delay include a Manhattan
    /// estimate of it.
    pub incomplete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unmeasured: Option<Unmeasured>,
}

impl MemberLengths {
    fn of(kind: MemberKind, id: Uuid, name: String, l: Lengths) -> MemberLengths {
        let nm = |v: Option<f64>| v.map(|v| Nm(v.round() as i64));
        MemberLengths {
            kind,
            id,
            name,
            routed_length: nm(l.routed),
            signal_length: nm(l.signal),
            delay: l.delay.map(|d| d.round().max(0.0) as u64),
            incomplete: l.incomplete,
            unmeasured: if l.broken {
                Some(Unmeasured::Broken)
            } else if l.more_than_two_pads {
                Some(Unmeasured::MoreThanTwoPads)
            } else if l.fewer_than_two_pads {
                Some(Unmeasured::FewerThanTwoPads)
            } else {
                None
            },
        }
    }
}

impl Meter<'_> {
    /// One member's figures; `None` when nothing of that kind has the UUID.
    pub fn member(&self, member: Member) -> Option<MemberLengths> {
        let Member { kind, id } = member;
        let (name, lengths) = match kind {
            MemberKind::Net => (self.pcb.net(id)?.name.clone(), self.net(id)),
            MemberKind::DiffPair => {
                let pair = self.pcb.diff_pair(id)?;
                (pair.name.clone(), self.diff_pair(pair))
            }
            MemberKind::SignalPath => {
                let path = self.pcb.signal_path(id)?;
                (path.name.clone(), self.signal_path(path))
            }
        };
        Some(MemberLengths::of(kind, id, name, lengths))
    }

    /// The Tracks the member's route runs along: a Net's between its two Pads, each of a
    /// pair's Nets', and every stretch of a Signal Path. Empty for a broken path and a
    /// Net without exactly two Pads.
    pub fn route_tracks(&self, member: Member) -> BTreeSet<Uuid> {
        let net_route = |net: Uuid| -> BTreeSet<Uuid> {
            match &self.pad_ends(net)[..] {
                [a, b] => self
                    .stretch(net, a, b)
                    .map(|r| r.tracks)
                    .unwrap_or_default(),
                _ => BTreeSet::new(),
            }
        };
        match member.kind {
            MemberKind::Net => net_route(member.id),
            MemberKind::DiffPair => self
                .pcb
                .diff_pair(member.id)
                .map(|p| {
                    let mut out = net_route(p.positive);
                    out.extend(net_route(p.negative));
                    out
                })
                .unwrap_or_default(),
            MemberKind::SignalPath => {
                let Some(path) = self.pcb.signal_path(member.id) else {
                    return BTreeSet::new();
                };
                if is_broken(self.pcb, path) {
                    return BTreeSet::new();
                }
                let mut stops: Vec<Vec<Item>> = vec![end_items(self.pcb, &path.start)];
                for hop in &path.hops {
                    stops.push(pad_items(self.pcb, hop.component, &hop.from));
                    stops.push(pad_items(self.pcb, hop.component, &hop.to));
                }
                stops.push(end_items(self.pcb, &path.end));
                let mut out = BTreeSet::new();
                for (pair, net) in stops.chunks(2).zip(nets(self.pcb, path)) {
                    let ([a, b], Some(net)) = (pair, net) else {
                        continue;
                    };
                    if let Some(route) = self.stretch(net, a, b) {
                        out.extend(route.tracks);
                    }
                }
                out
            }
        }
    }

    /// The Vias a Signal Path's route changes Layer through, stretch by stretch: never
    /// its end Vias, which add no height. `None` for a broken path.
    pub fn path_vias(&self, path: &SignalPath) -> Option<BTreeSet<Uuid>> {
        if is_broken(self.pcb, path) {
            return None;
        }
        let mut stops: Vec<Vec<Item>> = vec![end_items(self.pcb, &path.start)];
        for hop in &path.hops {
            stops.push(pad_items(self.pcb, hop.component, &hop.from));
            stops.push(pad_items(self.pcb, hop.component, &hop.to));
        }
        stops.push(end_items(self.pcb, &path.end));
        let ends: Vec<Item> = [&path.start, &path.end]
            .into_iter()
            .flat_map(|end| end_items(self.pcb, end))
            .collect();
        let mut out = BTreeSet::new();
        for (pair, net) in stops.chunks(2).zip(nets(self.pcb, path)) {
            let ([a, b], Some(net)) = (pair, net) else {
                continue;
            };
            if let Some(route) = self.stretch(net, a, b) {
                out.extend(route.heights.into_iter().filter_map(|item| match item {
                    Item::Via { uuid } if !ends.contains(&item) => Some(uuid),
                    _ => None,
                }));
            }
        }
        Some(out)
    }

    /// The delay per length of a Track of `net` on `layer` at `at`, fs per nm: the
    /// profile row its rule names, else the Layer's default; `None` where neither is known.
    pub fn track_speed(&self, net: Uuid, layer: Uuid, at: Point) -> Option<f64> {
        NetCosts { meter: self, net }.track(layer, at)
    }

    /// Every Signal Path, then every Differential Pair, then every Net, each by name.
    pub fn every_member(&self) -> Vec<Member> {
        let by_name = |mut v: Vec<(String, Uuid)>, kind: MemberKind| {
            v.sort();
            v.into_iter().map(move |(_, id)| Member { kind, id })
        };
        let paths = self.pcb.signal_paths().map(|p| (p.name.clone(), p.uuid));
        let pairs = self.pcb.diff_pairs().map(|p| (p.name.clone(), p.uuid));
        let nets = self.pcb.nets().map(|n| (n.name.clone(), n.uuid));
        by_name(paths.collect(), MemberKind::SignalPath)
            .chain(by_name(pairs.collect(), MemberKind::DiffPair))
            .chain(by_name(nets.collect(), MemberKind::Net))
            .collect()
    }
}
