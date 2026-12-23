//! The Signal Paths proposed between Components:
//! what `pcb.signal_path.candidates` returns and the `pcb.signal_path.create_between` dialog
//! lists to tick and add.
//!
//! - **From each Pad of the source to each Pad of each destination,** across up to `depth`
//!   series Components, with the same crossings as the by-hand search. A route never
//!   crosses the source or a destination itself.
//! - **Order:** source Pads by number (2 before 10), then destinations as given and their
//!   Pads by number, then fewest hops first.
//! - **The Nets to consider** are name patterns (`*` any run, `?` one character, case
//!   ignored). A path is proposed when any Net it runs on matches one.
//! - **Power Nets** (a Power Port's, or one with a Zone) are never passed through. A path
//!   starts or ends on one only when a pattern names it, so a lane between two parts does not
//!   list every pair of their ground Pads.
//! - **Names** follow `pcb.signal_path.add`'s default, and no two proposals share one, so
//!   all of them can be added in one `batch`. A proposal with the ends and hops of a path the
//!   board has is marked with that path and keeps its name.

use std::collections::{BTreeMap, BTreeSet};

use reda_command::CommandError;
use reda_model::net_name::name_key;
use reda_model::{Hop, PathEnd, PcbDocument, Project, SignalPath, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Reach, crossings, default_name, natural, numbered_pads, power_nets};
use crate::length::Meter;
use crate::{Copper, glob_match};

/// How many series Components a proposed path may cross: a number, or `"any"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Depth {
    /// At most this many.
    Hops(u32),
    /// As many as it takes.
    Unlimited(AnyDepth),
}

/// The word for an unlimited [`Depth`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnyDepth {
    Any,
}

impl Depth {
    pub const ANY: Depth = Depth::Unlimited(AnyDepth::Any);

    /// The most hops a route may take.
    fn limit(self) -> usize {
        match self {
            Depth::Hops(n) => n as usize,
            Depth::Unlimited(_) => usize::MAX,
        }
    }
}

/// What to propose paths between.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Between {
    /// The Component the paths start at (its Footprint instance on the board).
    pub source: Uuid,
    /// The Components they end at.
    pub destinations: Vec<Uuid>,
    /// Name patterns of the Nets to consider; every Net but the power Nets when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nets: Option<Vec<String>>,
    /// How many series Components a path may cross: 0, 1, 2, … or `"any"`.
    pub depth: Depth,
}

/// One proposed Signal Path: what `pcb.signal_path.add` takes to make it, with its Nets and
/// its Signal Length now.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Candidate {
    /// A name no path and no other proposal has, or the existing path's.
    pub name: String,
    /// A Pad of the source.
    pub start: PathEnd,
    /// A Pad of a destination.
    pub end: PathEnd,
    /// The series Components crossed, from the start.
    pub hops: Vec<Hop>,
    /// The Nets it runs on, one per stretch.
    pub nets: Vec<Uuid>,
    /// Their names.
    pub net_names: Vec<String>,
    /// Its Signal Length in nm; left out when it cannot be measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal_length: Option<i64>,
    /// Some stretch is unrouted, so the length is an estimate.
    pub incomplete: bool,
    /// The path the board already has with these ends and hops, which cannot be added
    /// twice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exists: Option<Uuid>,
}

/// Which Nets a query considers.
struct NetFilter {
    patterns: Option<Vec<String>>,
    power: BTreeSet<Uuid>,
}

impl NetFilter {
    fn matches(&self, pcb: &PcbDocument, net: Uuid) -> bool {
        let Some(patterns) = &self.patterns else {
            return false;
        };
        let name = pcb.net(net).map_or_else(String::new, |n| name_key(&n.name));
        patterns.iter().any(|p| glob_match(p, &name))
    }

    /// Whether a path may start or end on `net`.
    fn end(&self, pcb: &PcbDocument, net: Uuid) -> bool {
        !self.power.contains(&net) || self.matches(pcb, net)
    }

    /// Whether a route on `nets` is proposed.
    fn keeps(&self, pcb: &PcbDocument, nets: &[Uuid]) -> bool {
        self.patterns.is_none() || nets.iter().any(|n| self.matches(pcb, *n))
    }
}

/// The Pads of `component` a path may start or end at, by number in natural order, each
/// with its Net.
fn ends(pcb: &PcbDocument, component: Uuid, filter: &NetFilter) -> Vec<(String, Uuid)> {
    let Some(instance) = pcb.footprint(component) else {
        return Vec::new();
    };
    let mut out: Vec<(String, Uuid)> = numbered_pads(pcb, instance)
        .into_iter()
        .filter_map(|(number, (net, _))| Some((number, net?)))
        .filter(|(_, net)| filter.end(pcb, *net))
        .collect();
    out.sort_by(|a, b| natural(&a.0, &b.0));
    out
}

/// How many of the board's Nets the patterns match; every Net when there are none.
pub fn matching_nets(pcb: &PcbDocument, patterns: Option<&[String]>) -> usize {
    match patterns {
        None => pcb.nets().count(),
        Some(patterns) => {
            let keys: Vec<String> = patterns.iter().map(|p| name_key(p.trim())).collect();
            pcb.nets()
                .filter(|n| keys.iter().any(|p| glob_match(p, &name_key(&n.name))))
                .count()
        }
    }
}

/// Refuses a source or destination that is not a Component on the board, no destination,
/// the source as a destination, and an empty Net pattern.
pub fn check_between(pcb: &PcbDocument, query: &Between) -> Result<(), CommandError> {
    if pcb.footprint(query.source).is_none() {
        return Err(CommandError::invalid_params(
            "/source",
            format!("no Component on the board has UUID {}", query.source),
        ));
    }
    if query.destinations.is_empty() {
        return Err(CommandError::invalid_params(
            "/destinations",
            "name at least one destination Component",
        ));
    }
    for (i, d) in query.destinations.iter().enumerate() {
        let pointer = format!("/destinations/{i}");
        if *d == query.source {
            return Err(CommandError::invalid_params(
                &pointer,
                "the source cannot be a destination too",
            ));
        }
        if pcb.footprint(*d).is_none() {
            return Err(CommandError::invalid_params(
                &pointer,
                format!("no Component on the board has UUID {d}"),
            ));
        }
    }
    for (i, pattern) in query.nets.iter().flatten().enumerate() {
        if pattern.trim().is_empty() {
            return Err(CommandError::invalid_params(
                &format!("/nets/{i}"),
                "a Net pattern is empty",
            ));
        }
    }
    Ok(())
}

/// The paths proposed for `query`, as `pcb.signal_path.candidates` returns them. The
/// source and destinations are taken as checked; one not on the board proposes nothing.
/// With `copper`, each proposal carries its Signal Length.
pub fn candidates(
    project: &Project,
    pcb: &PcbDocument,
    copper: Option<&Copper>,
    query: &Between,
) -> Vec<Candidate> {
    let filter = NetFilter {
        patterns: query
            .nets
            .as_ref()
            .map(|list| list.iter().map(|p| name_key(p.trim())).collect()),
        power: power_nets(project, pcb),
    };
    let mut destinations: Vec<Uuid> = Vec::new();
    for d in &query.destinations {
        if *d != query.source && !destinations.contains(d) {
            destinations.push(*d);
        }
    }
    let targets: Vec<(Uuid, String, Uuid)> = destinations
        .iter()
        .flat_map(|d| {
            ends(pcb, *d, &filter)
                .into_iter()
                .map(move |(number, net)| (*d, number, net))
        })
        .collect();
    let target_nets: BTreeSet<Uuid> = targets.iter().map(|t| t.2).collect();
    let avoid: BTreeSet<Uuid> = std::iter::once(query.source)
        .chain(destinations.iter().copied())
        .collect();
    let crossings = crossings(pcb);
    let reach = Reach {
        crossings: &crossings,
        power: &filter.power,
        targets: &target_nets,
        depth: query.depth.limit(),
    };
    let meter = copper.map(|c| Meter::new(pcb, c));
    let mut taken: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for (number, start_net) in ends(pcb, query.source, &filter) {
        let mut by_net: BTreeMap<Uuid, Vec<Vec<Hop>>> = BTreeMap::new();
        for route in reach.from(start_net, &avoid) {
            if filter.keeps(pcb, &route.nets) {
                let net = *route.nets.last().expect("a route has a Net");
                by_net.entry(net).or_default().push(route.hops);
            }
        }
        for (component, pad, end_net) in &targets {
            for hops in by_net.get(end_net).into_iter().flatten() {
                let mut path = SignalPath {
                    uuid: Uuid::NIL,
                    name: String::new(),
                    start: PathEnd::pad(query.source, number.clone()),
                    end: PathEnd::pad(*component, pad.clone()),
                    hops: hops.clone(),
                };
                let existing = pcb.signal_paths().find(|p| p.same_route(&path));
                path.name = match existing {
                    Some(p) => p.name.clone(),
                    None => default_name(pcb, start_net, *end_net, &taken),
                };
                taken.insert(path.name.clone());
                let nets = super::nets(pcb, &path).into_iter().flatten().collect();
                out.push(candidate(pcb, meter.as_ref(), path, nets, existing));
            }
        }
    }
    out
}

fn candidate(
    pcb: &PcbDocument,
    meter: Option<&Meter<'_>>,
    path: SignalPath,
    nets: Vec<Uuid>,
    existing: Option<&SignalPath>,
) -> Candidate {
    let lengths = meter.map(|m| m.signal_path(&path)).unwrap_or_default();
    let net_names = nets
        .iter()
        .map(|n| pcb.net(*n).map_or_else(String::new, |n| n.name.clone()))
        .collect();
    Candidate {
        name: path.name,
        start: path.start,
        end: path.end,
        hops: path.hops,
        nets,
        net_names,
        signal_length: lengths.signal.map(|l| l.round() as i64),
        incomplete: lengths.incomplete,
        exists: existing.map(|p| p.uuid),
    }
}
