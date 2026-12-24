//! Signal Paths on the board: add (searching for the hops when none are given), set and
//! remove, and the settle step that moves a path
//! to the Via that replaced its end Via in one Command.

use std::collections::{BTreeMap, BTreeSet};

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, Registry, Unavailable,
};
use reda_model::{Hop, InDocument, Object, PathEnd, PcbDocument, SignalPath, Transaction, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{board_copper, needs_pcb, pcb};
use crate::signal_path::list::PathRow;
use crate::signal_path::{
    self as paths, Between, Candidate, DEFAULT_SEARCH_DEPTH, Route, check_between, end_net, pad_net,
};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(Add);
    registry.add(Set);
    registry.add(Remove);
    registry.add(Candidates);
    registry.add(List);
    registry.add_settle(settle);
}

fn default_depth() -> u32 {
    DEFAULT_SEARCH_DEPTH
}

fn path(pcb: &PcbDocument, uuid: Uuid) -> Result<&SignalPath, CommandError> {
    pcb.signal_path(uuid)
        .ok_or_else(|| CommandError::not_found(format!("no Signal Path has UUID {uuid}")))
}

/// A trimmed name that no other path (but `except`) has.
fn free_name(pcb: &PcbDocument, name: &str, except: Option<Uuid>) -> Result<String, CommandError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(CommandError::invalid_params("/name", "the name is empty"));
    }
    if let Some(other) = pcb.signal_path_named(name)
        && Some(other.uuid) != except
    {
        return Err(CommandError::invalid_params(
            "/name",
            format!("a Signal Path named {name:?} already exists"),
        ));
    }
    Ok(name.to_owned())
}

/// The Net of end `end` (at `pointer`), refusing an end that does not resolve or is on no
/// Net.
fn end_on_net(pcb: &PcbDocument, end: &PathEnd, pointer: &str) -> Result<Uuid, CommandError> {
    match end_net(pcb, end) {
        Some(Some(net)) => Ok(net),
        Some(None) => Err(CommandError::invalid_params(
            pointer,
            format!("{} is on no Net", describe_end(pcb, end)),
        )),
        None => Err(CommandError::invalid_params(
            pointer,
            match end {
                PathEnd::Pad(p) => match pcb.footprint(p.component) {
                    None => format!("no Component on the board has UUID {}", p.component),
                    Some(f) => format!("{} has no Pad {}", f.designator, p.pad),
                },
                PathEnd::Via(v) => format!("no Via has UUID {}", v.via),
            },
        )),
    }
}

/// An end as messages name it: `Pad 3 of U1` or `Via <uuid>`.
pub fn describe_end(pcb: &PcbDocument, end: &PathEnd) -> String {
    match end {
        PathEnd::Pad(p) => {
            let designator = pcb
                .footprint(p.component)
                .map_or_else(|| p.component.to_string(), |f| f.designator.clone());
            format!("Pad {} of {designator}", p.pad)
        }
        PathEnd::Via(v) => format!("Via {}", v.via),
    }
}

/// The Net each hop's Pads are on, refusing a hop whose Component or Pads are not there,
/// or whose two Pads are not on two different Nets.
fn hop_nets(pcb: &PcbDocument, hops: &[Hop]) -> Result<Vec<(Uuid, Uuid)>, CommandError> {
    let mut out = Vec::new();
    for (i, hop) in hops.iter().enumerate() {
        let at = format!("/hops/{i}");
        let Some(placed) = pcb.footprint(hop.component) else {
            return Err(CommandError::invalid_params(
                &format!("{at}/component"),
                format!("no Component on the board has UUID {}", hop.component),
            ));
        };
        let mut nets = [Uuid::NIL, Uuid::NIL];
        for (slot, (field, number)) in [("from", &hop.from), ("to", &hop.to)].iter().enumerate() {
            nets[slot] = match pad_net(pcb, hop.component, number) {
                Some(Some(net)) => net,
                Some(None) => {
                    return Err(CommandError::invalid_params(
                        &format!("{at}/{field}"),
                        format!("Pad {number} of {} is on no Net", placed.designator),
                    ));
                }
                None => {
                    return Err(CommandError::invalid_params(
                        &format!("{at}/{field}"),
                        format!("{} has no Pad {number}", placed.designator),
                    ));
                }
            };
        }
        if nets[0] == nets[1] {
            return Err(CommandError::invalid_params(
                &format!("{at}/to"),
                format!(
                    "Pads {} and {} of {} are on one Net: a hop crosses to another Net",
                    hop.from, hop.to, placed.designator
                ),
            ));
        }
        out.push((nets[0], nets[1]));
    }
    Ok(out)
}

/// Checks that the hops chain from the start's Net to the end's Net: each hop enters on
/// the Net the path is on.
fn check_chain(
    pcb: &PcbDocument,
    (start, end): (Uuid, Uuid),
    hops: &[(Uuid, Uuid)],
) -> Result<(), CommandError> {
    let name = |net: Uuid| pcb.net(net).map_or_else(String::new, |n| n.name.clone());
    let mut on = start;
    for (i, &(from, to)) in hops.iter().enumerate() {
        if from != on {
            return Err(CommandError::invalid_params(
                &format!("/hops/{i}/from"),
                format!(
                    "the path is on Net {} here, but this Pad is on Net {}",
                    name(on),
                    name(from)
                ),
            ));
        }
        on = to;
    }
    if on != end {
        let pointer = match hops.len() {
            0 => "/hops".to_owned(),
            n => format!("/hops/{}/to", n - 1),
        };
        return Err(CommandError::invalid_params(
            &pointer,
            format!(
                "the path reaches Net {}, but its end is on Net {}",
                name(on),
                name(end)
            ),
        ));
    }
    Ok(())
}

/// Refuses `path` when another path (but itself) runs between the same ends across the
/// same hops.
fn check_unique(pcb: &PcbDocument, path: &SignalPath) -> Result<(), CommandError> {
    if let Some(other) = pcb
        .signal_paths()
        .find(|p| p.uuid != path.uuid && p.same_route(path))
    {
        return Err(CommandError::rejected(format!(
            "Signal Path {:?} already runs between these ends across these hops",
            other.name
        )));
    }
    Ok(())
}

fn write(cx: &mut Context<'_>, path: SignalPath, new: bool) -> Result<(), CommandError> {
    let object = Object::SignalPath(InDocument::new(pcb(cx)?.uuid, path));
    let tx = cx.tx()?;
    if new {
        tx.insert(object)?;
    } else {
        tx.replace(object)?;
    }
    Ok(())
}

struct Add;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddParams {
    /// Unique among the board's paths; `<StartNet>_<EndNet>` (or `<Net>` on one Net)
    /// when left out, with `_2`, `_3`, … added when that is taken.
    #[serde(default)]
    pub name: Option<String>,
    /// `{component, pad}` (a Footprint instance and a Pad number) or `{via}`.
    pub start: PathEnd,
    /// `{component, pad}` or `{via}`.
    pub end: PathEnd,
    /// The series Components crossed, in order from the start, each `{component, from,
    /// to}` with two Pads on different Nets. Searched for when left out; `[]` is a path
    /// on one Net.
    #[serde(default)]
    pub hops: Option<Vec<Hop>>,
    /// How many series Components the search crosses at most: the
    /// `pcb.signal_path.search_depth` Preference, which front ends pass. 2 when left out.
    #[serde(default = "default_depth")]
    pub search_depth: u32,
    /// The new path's UUID; a new one when left out.
    #[serde(default)]
    pub uuid: Option<Uuid>,
}

/// What `pcb.signal_path.add` returns.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AddResult {
    pub uuid: Uuid,
    pub name: String,
    /// The hops it crosses, as given or found.
    pub hops: Vec<Hop>,
}

/// The error `pcb.signal_path.add` gives when its search finds several routes:
/// `rejected`, with the routes in `details.routes` to pick from and give as `hops`.
pub fn several_routes(routes: &[Route]) -> CommandError {
    CommandError {
        details: Some(json!({ "routes": routes })),
        ..CommandError::rejected(format!(
            "{} routes join these ends: pick one and give its hops",
            routes.len()
        ))
    }
}

impl Command for Add {
    const META: Meta = Meta {
        id: "pcb.signal_path.add",
        title: "Add Signal Path",
        description: "Makes a Signal Path between two Pads or Vias. Without `hops` it searches \
                      for the routes across up to `search_depth` series Components (two-Pad \
                      Components, and resistor packs to the facing Pad), never through a Net \
                      a Power Port names or that has a Zone: one route makes the path, \
                      several are refused with the routes in `details.routes` to pick from. \
                      Given hops are not restricted. An exact duplicate is refused.",
        category: "pcb",
        icon: "net",
        kind: Kind::Edit,
    };
    type Params = AddParams;
    type Output = AddResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: AddParams) -> Result<AddResult, CommandError> {
        if let Some(uuid) = p.uuid
            && cx.project()?.object(uuid).is_some()
        {
            return Err(CommandError::invalid_params(
                "/uuid",
                "that UUID is already in use",
            ));
        }
        let uuid = p.uuid.unwrap_or_else(|| cx.new_id());
        let project = cx.project()?;
        let pcb = pcb(cx)?;
        let start = end_on_net(pcb, &p.start, "/start")?;
        let end = end_on_net(pcb, &p.end, "/end")?;
        if p.start == p.end {
            return Err(CommandError::invalid_params(
                "/end",
                "a path's two ends must differ",
            ));
        }
        let hops = match p.hops {
            Some(hops) => {
                let nets = hop_nets(pcb, &hops)?;
                check_chain(pcb, (start, end), &nets)?;
                hops
            }
            None => {
                let mut found = paths::search(
                    project,
                    pcb,
                    (&p.start, &p.end),
                    (start, end),
                    p.search_depth,
                );
                match found.len() {
                    0 => {
                        return Err(CommandError::rejected(format!(
                            "no route joins {} and {} across up to {} series Components; \
                             give the hops",
                            describe_end(pcb, &p.start),
                            describe_end(pcb, &p.end),
                            p.search_depth
                        )));
                    }
                    1 => found.remove(0).hops,
                    _ => return Err(several_routes(&found)),
                }
            }
        };
        let name = match &p.name {
            Some(name) => free_name(pcb, name, None)?,
            None => paths::default_name(pcb, start, end, &BTreeSet::new()),
        };
        let path = SignalPath {
            uuid,
            name: name.clone(),
            start: p.start,
            end: p.end,
            hops: hops.clone(),
        };
        check_unique(pcb, &path)?;
        write(cx, path, true)?;
        Ok(AddResult { uuid, name, hops })
    }
}

struct Set;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetParams {
    /// The path to change.
    pub path: Uuid,
    /// Its new name, unique among the board's paths.
    #[serde(default)]
    pub name: Option<String>,
    /// A new start: `{component, pad}` or `{via}`.
    #[serde(default)]
    pub start: Option<PathEnd>,
    /// A new end.
    #[serde(default)]
    pub end: Option<PathEnd>,
    /// New hops, replacing them all; `[]` for none.
    #[serde(default)]
    pub hops: Option<Vec<Hop>>,
}

impl Command for Set {
    const META: Meta = Meta {
        id: "pcb.signal_path.set",
        title: "Set Signal Path",
        description: "Renames a Signal Path, or changes its ends or hops, keeping its UUID \
                      and so its rule and group membership: how a broken path is repaired. \
                      What is given must resolve; once the path holds again, its hops must \
                      chain from the start's Net to the end's.",
        category: "pcb",
        icon: "net",
        kind: Kind::Edit,
    };
    type Params = SetParams;
    type Output = ();

    /// Its `path` is a Signal Path.
    fn paths(&self) -> &'static [&'static str] {
        &[]
    }

    fn needs(&self, _params: &serde_json::Value) -> Vec<reda_command::Need> {
        vec![reda_command::Need::own(reda_command::Permission::DraftEdit)]
    }

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: SetParams) -> Result<(), CommandError> {
        let pcb = pcb(cx)?;
        let mut next = path(pcb, p.path)?.clone();
        if let Some(name) = &p.name {
            next.name = free_name(pcb, name, Some(next.uuid))?;
        }
        if let Some(start) = p.start {
            end_on_net(pcb, &start, "/start")?;
            next.start = start;
        }
        if let Some(end) = p.end {
            end_on_net(pcb, &end, "/end")?;
            next.end = end;
        }
        if let Some(hops) = p.hops {
            hop_nets(pcb, &hops)?;
            next.hops = hops;
        }
        if next.start == next.end {
            return Err(CommandError::invalid_params(
                "/end",
                "a path's two ends must differ",
            ));
        }
        if let (Some(Some(start)), Some(Some(end))) =
            (end_net(pcb, &next.start), end_net(pcb, &next.end))
            && let Ok(nets) = hop_nets(pcb, &next.hops)
        {
            check_chain(pcb, (start, end), &nets)?;
        }
        check_unique(pcb, &next)?;
        write(cx, next, false)
    }
}

struct Remove;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveParams {
    /// The paths to remove. Their copper stays.
    pub paths: Vec<Uuid>,
}

impl Command for Remove {
    const META: Meta = Meta {
        id: "pcb.signal_path.remove",
        title: "Remove Signal Paths",
        description: "Removes Signal Paths; the copper and Nets they run over stay.",
        category: "pcb",
        icon: "delete",
        kind: Kind::Edit,
    };
    type Params = RemoveParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: RemoveParams) -> Result<(), CommandError> {
        let pcb = pcb(cx)?;
        for (i, &uuid) in p.paths.iter().enumerate() {
            if pcb.signal_path(uuid).is_none() {
                return Err(CommandError::invalid_params(
                    &format!("/paths/{i}"),
                    format!("no Signal Path has UUID {uuid}"),
                ));
            }
        }
        let gone: BTreeSet<Uuid> = p.paths.into_iter().collect();
        let tx = cx.tx()?;
        for uuid in gone {
            tx.remove(uuid)?;
        }
        Ok(())
    }
}

struct Candidates;

/// What `pcb.signal_path.candidates` returns.
#[derive(Serialize, JsonSchema)]
pub struct CandidatesResult {
    /// The proposed paths: by source Pad, then destination and its Pads, then fewest hops.
    pub candidates: Vec<Candidate>,
}

impl Command for Candidates {
    const META: Meta = Meta {
        id: "pcb.signal_path.candidates",
        title: "Signal Path Candidates",
        description: "The Signal Paths proposed from each Pad of a source Component to each \
                      Pad of the destinations, across up to `depth` series Components (or \
                      `\"any\"`), as `pcb.signal_path.create_between` lists them. `nets` are \
                      name patterns (`*`, `?`, case ignored): a path is proposed when a Net it \
                      runs on matches. Power Nets are never crossed, and a path starts or ends \
                      on one only when a pattern names it. Each comes with its hops, Nets, \
                      Signal Length now and, when the board has it already, `exists`; add \
                      the others with `pcb.signal_path.add`, all in one `batch`.",
        category: "pcb",
        icon: "net",
        kind: Kind::Query,
    };
    type Params = Between;
    type Output = CandidatesResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: Between) -> Result<CandidatesResult, CommandError> {
        let pcb = pcb(cx)?;
        check_between(pcb, &p)?;
        let copper = board_copper(cx)?;
        Ok(CandidatesResult {
            candidates: paths::candidates(cx.project()?, pcb, Some(&copper), &p),
        })
    }
}

/// Moves a path off an end Via the edit removed onto the one Via of the same Net the edit
/// added, when there is exactly one; otherwise the path is left broken. A move that would
/// make the path a duplicate of another is not made.
pub fn settle(tx: &mut Transaction<'_>) -> Result<(), CommandError> {
    let Some(pcb) = tx.project().pcb() else {
        return Ok(());
    };
    if pcb.signal_paths().next().is_none() {
        return Ok(());
    }
    let mut removed: BTreeMap<Uuid, Option<Uuid>> = BTreeMap::new();
    let mut added: BTreeMap<Option<Uuid>, Vec<Uuid>> = BTreeMap::new();
    for (uuid, change) in tx.changes().iter() {
        match (&change.before, &change.after) {
            (Some(Object::Via(v)), None) => {
                removed.insert(*uuid, v.object.net);
            }
            (None, Some(Object::Via(v))) => added.entry(v.object.net).or_default().push(*uuid),
            _ => {}
        }
    }
    if removed.is_empty() {
        return Ok(());
    }
    let replacement = |via: Uuid| -> Option<Uuid> {
        let net = removed.get(&via)?.as_ref()?;
        match added.get(&Some(*net))?.as_slice() {
            [one] => Some(*one),
            _ => None,
        }
    };
    let document = pcb.uuid;
    let mut moved: Vec<SignalPath> = Vec::new();
    for path in pcb.signal_paths() {
        let mut next = path.clone();
        for end in [&mut next.start, &mut next.end] {
            if let Some(new) = end.as_via().and_then(replacement) {
                *end = PathEnd::via(new);
            }
        }
        let duplicate = next.start == next.end
            || pcb
                .signal_paths()
                .chain(&moved)
                .any(|p| p.uuid != next.uuid && p.same_route(&next));
        if next != *path && !duplicate {
            moved.push(next);
        }
    }
    for path in moved {
        tx.replace(Object::SignalPath(InDocument::new(document, path)))?;
    }
    Ok(())
}

struct List;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListParams {
    /// Keep only the paths marked broken, failing or incomplete, as the Board navigator's
    /// Problems only toggle does.
    #[serde(default)]
    pub problems_only: bool,
}

/// What `pcb.signal_path.list` returns.
#[derive(Serialize, JsonSchema)]
pub struct ListResult {
    /// Every path, by name.
    pub paths: Vec<PathRow>,
}

impl Command for List {
    const META: Meta = Meta {
        id: "pcb.signal_path.list",
        title: "List Signal Paths",
        description: "Every Signal Path, by name, as the Board navigator's Signal Paths mode \
                      lists it: its id, name, its two ends (a Pad named as `U1-6`, or a Via), \
                      its hops, the Nets of its chain, its Routed Length, Signal Length and \
                      delay with the `length` limits that apply and its Matched Groups (as \
                      `pcb.length.report` gives them), why it is broken, its mark (broken, \
                      failing, incomplete or none) and its Tuning Patterns. Lengths are in \
                      nm and delays in whole fs; a broken path has none.",
        category: "pcb",
        icon: "net",
        kind: Kind::Query,
    };
    type Params = ListParams;
    type Output = ListResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: ListParams) -> Result<ListResult, CommandError> {
        let pcb = pcb(cx)?;
        let copper = board_copper(cx)?;
        let meter = crate::length::Meter::new(pcb, &copper);
        let mut paths = paths::list::paths(pcb, &copper, &meter);
        if p.problems_only {
            paths.retain(|r| r.mark.is_problem());
        }
        Ok(ListResult { paths })
    }
}
