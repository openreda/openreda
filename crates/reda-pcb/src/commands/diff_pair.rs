//! Differential Pairs on the board: add, rename, remove and swap polarity, and the query
//! that proposes pairs from Net names.
//! A pair that came from the schematic is changed there and Synced, so the board's
//! Commands refuse it.

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, Registry, Unavailable,
};
use reda_model::{DiffPair, InDocument, Object, PairOrigin, PcbDocument, Project, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Created, needs_pcb, pcb};
use crate::diff_pair::list::PairRow;
use crate::diff_pair::{Candidate, candidates, suffixes_or_project};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(Add);
    registry.add(Set);
    registry.add(Remove);
    registry.add(SwapPolarity);
    registry.add(Candidates);
    registry.add(List);
}

/// Why the board refuses to change a schematic pair.
fn from_schematic(pair: &DiffPair) -> CommandError {
    CommandError::rejected(format!(
        "pair {:?} came from the schematic: change its Nets' names there, then Sync",
        pair.name
    ))
}

fn pair(pcb: &PcbDocument, uuid: Uuid) -> Result<&DiffPair, CommandError> {
    pcb.diff_pair(uuid)
        .ok_or_else(|| CommandError::not_found(format!("no Differential Pair has UUID {uuid}")))
}

/// A board pair, refusing a schematic one.
fn board_pair(pcb: &PcbDocument, uuid: Uuid) -> Result<DiffPair, CommandError> {
    let pair = pair(pcb, uuid)?;
    if pair.from_schematic() {
        return Err(from_schematic(pair));
    }
    Ok(pair.clone())
}

/// A trimmed name that no other pair (but `except`) has.
fn free_name(pcb: &PcbDocument, name: &str, except: Option<Uuid>) -> Result<String, CommandError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(CommandError::invalid_params("/name", "the name is empty"));
    }
    if let Some(other) = pcb.diff_pair_named(name)
        && Some(other.uuid) != except
    {
        return Err(CommandError::invalid_params(
            "/name",
            format!("a Differential Pair named {name:?} already exists"),
        ));
    }
    Ok(name.to_owned())
}

/// Checks that `net` is a Net in no pair; `pointer` names the param.
fn free_net(pcb: &PcbDocument, net: Uuid, pointer: &str) -> Result<(), CommandError> {
    let Some(found) = pcb.net(net) else {
        return Err(CommandError::invalid_params(
            pointer,
            format!("no Net has UUID {net}"),
        ));
    };
    if let Some(other) = pcb.diff_pair_of_net(net) {
        return Err(CommandError::invalid_params(
            pointer,
            format!(
                "Net {:?} is already in pair {:?}; a Net is in at most one pair",
                found.name, other.name
            ),
        ));
    }
    Ok(())
}

fn write(cx: &mut Context<'_>, pair: DiffPair) -> Result<(), CommandError> {
    let document = pcb(cx)?.uuid;
    cx.tx()?
        .replace(Object::DiffPair(InDocument::new(document, pair)))?;
    Ok(())
}

struct Add;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddParams {
    /// Unique among the board's pairs.
    name: String,
    /// The positive Net, in no pair.
    positive: Uuid,
    /// The negative Net, in no pair and not the positive one.
    negative: Uuid,
    /// The new pair's UUID; a new one when left out.
    #[serde(default)]
    uuid: Option<Uuid>,
}

impl Command for Add {
    const META: Meta = Meta {
        id: "pcb.diff_pair.add",
        title: "Add Differential Pair",
        description: "Makes a board Differential Pair over two Nets that are in no pair. The \
                      names need not match: any two different Nets will do.",
        category: "pcb",
        icon: "net",
        kind: Kind::Edit,
    };
    type Params = AddParams;
    type Output = Created;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: AddParams) -> Result<Created, CommandError> {
        if let Some(uuid) = p.uuid
            && cx.project()?.object(uuid).is_some()
        {
            return Err(CommandError::invalid_params(
                "/uuid",
                "that UUID is already in use",
            ));
        }
        let uuid = p.uuid.unwrap_or_else(|| cx.new_id());
        let pcb = pcb(cx)?;
        let document = pcb.uuid;
        let name = free_name(pcb, &p.name, None)?;
        free_net(pcb, p.positive, "/positive")?;
        if p.negative == p.positive {
            return Err(CommandError::invalid_params(
                "/negative",
                "the two Nets of a pair must differ",
            ));
        }
        free_net(pcb, p.negative, "/negative")?;
        let pair = DiffPair {
            uuid,
            name,
            positive: p.positive,
            negative: p.negative,
            origin: PairOrigin::Board,
        };
        cx.tx()?
            .insert(Object::DiffPair(InDocument::new(document, pair)))?;
        Ok(Created { uuid })
    }
}

struct Set;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetParams {
    /// The board pair to change.
    pair: Uuid,
    /// Its new name, unique among the board's pairs; unchanged when left out.
    #[serde(default)]
    name: Option<String>,
}

impl Command for Set {
    const META: Meta = Meta {
        id: "pcb.diff_pair.set",
        title: "Set Differential Pair",
        description: "Renames a board Differential Pair. A pair from the schematic is \
                      refused: it is renamed there and Synced.",
        category: "pcb",
        icon: "net",
        kind: Kind::Edit,
    };
    type Params = SetParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: SetParams) -> Result<(), CommandError> {
        let pcb = pcb(cx)?;
        let mut pair = board_pair(pcb, p.pair)?;
        if let Some(name) = p.name {
            pair.name = free_name(pcb, &name, Some(pair.uuid))?;
        }
        write(cx, pair)
    }
}

struct Remove;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveParams {
    /// The board pairs to remove. Their Nets stay.
    pairs: Vec<Uuid>,
}

impl Command for Remove {
    const META: Meta = Meta {
        id: "pcb.diff_pair.remove",
        title: "Remove Differential Pairs",
        description: "Removes board Differential Pairs and the rule records scoped to them; \
                      their Nets and copper stay. Refused, removing none, when any is a pair \
                      from the schematic: it is removed there and Synced.",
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
        for &uuid in &p.pairs {
            board_pair(pcb, uuid)?;
        }
        let mut seen = std::collections::BTreeSet::new();
        let gone: Vec<(Uuid, Vec<Uuid>)> = p
            .pairs
            .into_iter()
            .filter(|u| seen.insert(*u))
            .map(|u| (u, crate::diff_pair::scoped_records(pcb, u)))
            .collect();
        let tx = cx.tx()?;
        for (uuid, records) in gone {
            for record in records {
                tx.remove(record)?;
            }
            tx.remove(uuid)?;
        }
        Ok(())
    }
}

struct SwapPolarity;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SwapParams {
    /// The board pair whose positive and negative Nets trade places.
    pair: Uuid,
}

impl Command for SwapPolarity {
    const META: Meta = Meta {
        id: "pcb.diff_pair.swap_polarity",
        title: "Swap Polarity",
        description: "Swaps a board Differential Pair's positive and negative Net. A pair \
                      from the schematic is refused: swap the Net names there and Sync.",
        category: "pcb",
        icon: "flip",
        kind: Kind::Edit,
    };
    type Params = SwapParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: SwapParams) -> Result<(), CommandError> {
        let mut pair = board_pair(pcb(cx)?, p.pair)?;
        std::mem::swap(&mut pair.positive, &mut pair.negative);
        write(cx, pair)
    }
}

struct Candidates;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidatesParams {
    /// The suffix list as `[positive, negative]` pairs, tried in order; the Project's
    /// list (`schematic.differential_pairs.suffixes`) when left out.
    #[serde(default)]
    pub suffixes: Option<Vec<[String; 2]>>,
}

impl CandidatesParams {
    /// The suffix list the params give, checked: no empty suffix, and the two halves of a
    /// suffix pair differ. `project`'s list when they give none.
    pub fn suffixes(&self, project: &Project) -> Result<Vec<(String, String)>, CommandError> {
        suffixes_or_project(self.suffixes.as_deref(), project)
    }
}

/// What `pcb.diff_pair.candidates` returns.
#[derive(Serialize, JsonSchema)]
pub struct CandidatesResult {
    /// The proposed pairs, sorted by name.
    pub candidates: Vec<Candidate>,
}

impl Command for Candidates {
    const META: Meta = Meta {
        id: "pcb.diff_pair.candidates",
        title: "Differential Pair Candidates",
        description: "The pairs the suffix list (the Project's when left out) finds among \
                      Nets that are in no pair: two Nets whose names share a base and end in \
                      the two halves of one suffix pair. Each can be added with `pcb.diff_pair.add`, all in one `batch`.",
        category: "pcb",
        icon: "net",
        kind: Kind::Query,
    };
    type Params = CandidatesParams;
    type Output = CandidatesResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: CandidatesParams,
    ) -> Result<CandidatesResult, CommandError> {
        let suffixes = p.suffixes(cx.project()?)?;
        Ok(CandidatesResult {
            candidates: candidates(pcb(cx)?, &suffixes),
        })
    }
}

struct List;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListParams {
    /// Keep only the pairs marked failing or incomplete, as the Board navigator's
    /// Problems only toggle does.
    #[serde(default)]
    pub problems_only: bool,
}

/// What `pcb.diff_pair.list` returns.
#[derive(Serialize, JsonSchema)]
pub struct ListResult {
    /// Every pair, by name.
    pub pairs: Vec<PairRow>,
}

impl Command for List {
    const META: Meta = Meta {
        id: "pcb.diff_pair.list",
        title: "List Differential Pairs",
        description: "Every Differential Pair, by name, as the Board navigator's Pairs mode \
                      lists it: its id, name, origin, its two Nets with each Net's Routed \
                      Length, its own lengths (the average of its Nets), its skew and \
                      uncoupled length against their `diff_pair` limits, the `length` limits \
                      that apply and its Matched Groups (as `pcb.length.report` gives them), \
                      its mark (failing, incomplete or none) and its Tuning Patterns. \
                      Lengths are in nm and delays in whole fs.",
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
        let copper = super::board_copper(cx)?;
        let meter = crate::length::Meter::new(pcb, &copper);
        let mut pairs = crate::diff_pair::list::pairs(pcb, &meter);
        if p.problems_only {
            pairs.retain(|r| r.mark.is_problem());
        }
        Ok(ListResult { pairs })
    }
}
