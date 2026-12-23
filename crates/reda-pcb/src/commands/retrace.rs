//! `pcb.track.retrace` and `pcb.diff_pair.retrace`: placed copper back at its rule's values
//! through the router.

use std::collections::BTreeSet;

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, Registry, Unavailable,
};
use reda_model::{InDocument, Object, PcbDocument, TrackGeometry, TuningPattern, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::tuning::{Carried, rewind};
use super::{board_copper, needs_pcb, pcb};
use crate::drag::Plan;
use crate::route::Pushed;
use crate::route::retrace::{self, Target};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(TrackRetrace);
    registry.add(PairRetrace);
}

/// What a retrace did.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct Retraced {
    /// The Tracks that took their rule's values, sorted.
    pub retraced: Vec<Uuid>,
    /// New Tracks: pieces beyond a Rule Area's edge, and jogs, sorted.
    pub added: Vec<Uuid>,
    /// Tracks deleted where a line has fewer pieces now, sorted.
    pub deleted: Vec<Uuid>,
    /// Every Track and Via of other Nets that was pushed aside, sorted.
    pub pushed: Vec<Uuid>,
    /// Locked Tracks not at their rule's values, which stay as they are, sorted.
    pub locked: Vec<Uuid>,
    /// Tracks left as they are because there is no room for the rule's values, even with
    /// their neighbours pushed aside, sorted.
    pub blocked: Vec<Uuid>,
    /// Tracks of a pair's Net not at their rule's width that run coupled, which
    /// `pcb.diff_pair.retrace` resets with their gap, sorted. A Tuning Pattern that folds
    /// both Nets is listed by its own UUID.
    pub coupled: Vec<Uuid>,
    /// Tuning Patterns made again at the new width and gap and refilled to their aim,
    /// sorted; their segments are in none of the other lists. One that no longer fits is
    /// in `blocked`, with its copper as it was, and a locked one in `locked`.
    pub patterns: Vec<Uuid>,
}

impl Retraced {
    fn append(&mut self, other: Retraced) {
        self.retraced.extend(other.retraced);
        self.added.extend(other.added);
        self.deleted.extend(other.deleted);
        self.pushed.extend(other.pushed);
        self.locked.extend(other.locked);
        self.blocked.extend(other.blocked);
        self.coupled.extend(other.coupled);
        self.patterns.extend(other.patterns);
    }

    /// Sorts each list, each object once. A Track is where it ended up: one added and
    /// changed again is `added`.
    fn tidy(mut self, pcb: &PcbDocument) -> Retraced {
        let plain = |t: &Uuid| pcb.track(*t).is_some() && pcb.pattern_of_track(*t).is_none();
        self.retraced.retain(plain);
        self.added.retain(plain);
        self.deleted.retain(|t| pcb.track(*t).is_none());
        let set = |v: &mut Vec<Uuid>| {
            v.sort();
            v.dedup();
        };
        let gone: BTreeSet<Uuid> = self.deleted.iter().copied().collect();
        self.added.retain(|t| !gone.contains(t));
        let added: BTreeSet<Uuid> = self.added.iter().copied().collect();
        self.retraced
            .retain(|t| !gone.contains(t) && !added.contains(t));
        for v in [
            &mut self.retraced,
            &mut self.added,
            &mut self.deleted,
            &mut self.pushed,
            &mut self.locked,
            &mut self.blocked,
            &mut self.coupled,
            &mut self.patterns,
        ] {
            set(v);
        }
        self
    }
}

/// Writes `plan` and the neighbours it pushed.
fn write(
    cx: &mut Context<'_>,
    mut plan: Plan,
    pushed: &[Pushed],
    out: &mut Retraced,
) -> Result<(), CommandError> {
    let document = pcb(cx)?.uuid;
    for track in &mut plan.created {
        track.uuid = cx.new_id();
    }
    let tx = cx.tx()?;
    for track in plan.modified {
        out.retraced.push(track.uuid);
        tx.replace(Object::Track(InDocument::new(document, track)))?;
    }
    for track in plan.created {
        out.added.push(track.uuid);
        tx.insert(Object::Track(InDocument::new(document, track)))?;
    }
    for uuid in plan.deleted {
        out.deleted.push(uuid);
        tx.remove(uuid)?;
    }
    super::track_edit::run_pushed(cx, crate::route::commit_pushed(pushed))?;
    out.pushed.extend(pushed.iter().flat_map(|p| p.objects()));
    Ok(())
}

/// Gives `targets` their widths through the router, all at once where they all fit, else
/// by halves, so only what has no room stays.
fn grow(cx: &mut Context<'_>, targets: &[Target], out: &mut Retraced) -> Result<(), CommandError> {
    if targets.is_empty() {
        return Ok(());
    }
    let copper = board_copper(cx)?;
    let plan = retrace::plan(targets);
    let pushed = retrace::push(&copper, pcb(cx)?, &plan);
    drop(copper);
    match pushed {
        Ok(pushed) => write(cx, plan, &pushed, out),
        Err(_) if targets.len() == 1 => {
            out.blocked.push(targets[0].track);
            Ok(())
        }
        Err(_) => {
            let (first, second) = targets.split_at(targets.len() / 2);
            grow(cx, first, out)?;
            grow(cx, second, out)
        }
    }
}

/// Whether a pattern's copper is at another width than its rule's, or a pair pattern's two
/// Tracks at another gap.
fn off_rule(pcb: &PcbDocument, pattern: &TuningPattern) -> bool {
    (pattern.all_segments())
        .filter_map(|t| pcb.track(*t))
        .any(|t| retrace::off_rule(pcb, t))
        || retrace::pair::pattern_off_gap(pcb, pattern)
}

/// Runs `retrace` with the Tuning Patterns `which` picks taken off, and places them again on
/// the new lines. One that no longer fits is left as it was, and the rest run again round
/// it.
fn around_patterns(
    cx: &mut Context<'_>,
    which: &dyn Fn(&TuningPattern) -> bool,
    out: &mut Retraced,
    retrace: &dyn Fn(&mut Context<'_>, &mut Retraced) -> Result<(), CommandError>,
) -> Result<(), CommandError> {
    let board = pcb(cx)?;
    let mut carried: Vec<Uuid> = Vec::new();
    for pattern in board.tuning_patterns().filter(|p| which(p)) {
        if !pattern.locked {
            carried.push(pattern.uuid);
        } else if off_rule(board, pattern) {
            out.locked.push(pattern.uuid);
        }
    }
    while !carried.is_empty() {
        let before = pcb(cx)?.clone();
        let lifted = Carried::lift(cx, &carried)?;
        let mut run = Retraced::default();
        retrace(cx, &mut run)?;
        let down = lifted.set_down(cx)?;
        if down.failed.is_empty() {
            run.patterns = down.remade;
            out.append(run);
            return Ok(());
        }
        rewind(cx, &before)?;
        carried.retain(|p| !down.failed.contains(p));
        out.blocked.extend(down.failed);
    }
    retrace(cx, out)
}

pub struct TrackRetrace;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackRetraceParams {
    /// The Nets whose Tracks to reset.
    pub nets: Vec<Uuid>,
}

impl Command for TrackRetrace {
    const META: Meta = Meta {
        id: "pcb.track.retrace",
        title: "Retrace Nets",
        description: "Resets the Tracks of the given Nets to their rule's `preferred` width \
                      for each Layer, each side of a Rule Area's edge at its own, and clears \
                      the Nets' remembered width. It goes through the router: where a Track \
                      grows, neighbours are pushed aside, and one with no room stays as it \
                      is (`blocked`). Centrelines stay. Locked Tracks are skipped. A \
                      Tuning Pattern is made again and refilled to its aim. A pair's \
                      coupled stretches are left to `pcb.diff_pair.retrace` \
                      (`coupled`). One undo step.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = TrackRetraceParams;
    type Output = Retraced;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: TrackRetraceParams) -> Result<Retraced, CommandError> {
        if p.nets.is_empty() {
            return Err(CommandError::invalid_params(
                "/nets",
                "give at least one Net to retrace",
            ));
        }
        for (i, net) in p.nets.iter().enumerate() {
            if pcb(cx)?.net(*net).is_none() {
                return Err(CommandError::invalid_params(
                    &format!("/nets/{i}"),
                    format!("no Net has UUID {net}"),
                ));
            }
        }
        let mut out = Retraced::default();
        let nets: BTreeSet<Uuid> = p.nets.into_iter().collect();
        for &net in &nets {
            let board = pcb(cx)?;
            out.coupled.extend(
                (board.tuning_patterns())
                    .filter(|p| p.partner.is_some() && p.nets().contains(&net))
                    .filter(|p| off_rule(board, p))
                    .map(|p| p.uuid),
            );
            let own = |p: &TuningPattern| p.partner.is_none() && p.net == net;
            around_patterns(cx, &own, &mut out, &|cx, out| {
                let copper = board_copper(cx)?;
                let found = retrace::net(&copper, pcb(cx)?, net);
                drop(copper);
                out.locked.extend(found.locked);
                out.coupled.extend(found.coupled);
                let (grows, shrinks): (Vec<Target>, Vec<Target>) =
                    found.targets.into_iter().partition(|t| t.grows);
                write(cx, retrace::plan(&shrinks), &[], out)?;
                grow(cx, &grows, out)
            })?;
        }
        forget_widths(cx, nets)?;
        Ok(out.tidy(pcb(cx)?))
    }
}

/// Clears the remembered width of `nets`, so that the next route on each starts at its
/// rule's.
fn forget_widths(cx: &mut Context<'_>, nets: BTreeSet<Uuid>) -> Result<(), CommandError> {
    let document = pcb(cx)?.uuid;
    for net in nets {
        let mut net = pcb(cx)?.net(net).expect("checked").clone();
        if net.routing.width.take().is_some() {
            cx.tx()?
                .replace(Object::Net(InDocument::new(document, net)))?;
        }
    }
    Ok(())
}

pub struct PairRetrace;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PairRetraceParams {
    /// The Differential Pairs whose coupled stretches to reset.
    pub pairs: Vec<Uuid>,
}

impl Command for PairRetrace {
    const META: Meta = Meta {
        id: "pcb.diff_pair.retrace",
        title: "Retrace Differential Pairs",
        description: "Resets the coupled stretches of the given pairs to their rule's \
                      `preferred` width and gap for each Layer, about their own centreline: \
                      the step to run after a pair's rule or impedance target changes. \
                      Lead-ins at the stretch's width take the new one. At a Rule Area's edge both \
                      Tracks break and the gap changes by a jog just inside the tighter \
                      side. It pushes neighbours as a route does; a stretch with no room \
                      stays as it is (`blocked`), and so do locked Tracks and the ones \
                      coupled with them. A Tuning Pattern is made again at the new width and gap \
                      and refilled to its aim. Clears the remembered width of the \
                      pairs' Nets. One undo step.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = PairRetraceParams;
    type Output = Retraced;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: PairRetraceParams) -> Result<Retraced, CommandError> {
        if p.pairs.is_empty() {
            return Err(CommandError::invalid_params(
                "/pairs",
                "give at least one Differential Pair to retrace",
            ));
        }
        for (i, pair) in p.pairs.iter().enumerate() {
            if pcb(cx)?.diff_pair(*pair).is_none() {
                return Err(CommandError::invalid_params(
                    &format!("/pairs/{i}"),
                    format!("no Differential Pair has UUID {pair}"),
                ));
            }
        }
        let mut out = Retraced::default();
        let mut reset = BTreeSet::new();
        for pair in p.pairs.into_iter().collect::<BTreeSet<Uuid>>() {
            let found = pcb(cx)?.diff_pair(pair).expect("checked");
            let nets = [found.positive, found.negative];
            reset.extend(nets);
            let own = |p: &TuningPattern| p.nets().iter().any(|n| nets.contains(n));
            around_patterns(cx, &own, &mut out, &|cx, out| retrace_pair(cx, pair, out))?;
        }
        forget_widths(cx, reset)?;
        Ok(out.tidy(pcb(cx)?))
    }
}

/// The most times a pair's lines are looked at again: a line coupled with several others is
/// laid again beside one of them at a time.
const PASSES: usize = 16;

fn retrace_pair(cx: &mut Context<'_>, pair: Uuid, out: &mut Retraced) -> Result<(), CommandError> {
    {
        let copper = board_copper(cx)?;
        let board = pcb(cx)?;
        let found = board.diff_pair(pair).expect("checked");
        out.locked
            .extend(retrace::pair::locked_tracks(&copper, board, found));
    }
    let mut blocked: BTreeSet<Uuid> = BTreeSet::new();
    for _ in 0..PASSES {
        let copper = board_copper(cx)?;
        let board = pcb(cx)?;
        let found = board.diff_pair(pair).expect("checked");
        // The lines laid again in this pass: what else was found of them is out of date.
        let mut stale: BTreeSet<Uuid> = BTreeSet::new();
        let mut changed = false;
        // What had no room may have it now, beside what the last pass laid again.
        blocked.clear();
        let coupled = retrace::pair::coupled(&copper, board, found);
        drop(copper);
        for lines in coupled {
            if lines.all_tracks().any(|t| stale.contains(&t)) {
                continue;
            }
            // Every stretch at once where they all fit, else one more at a time.
            let all: Vec<usize> = (0..lines.len())
                .filter(|&k| !lines.tracks(k).iter().any(|t| blocked.contains(t)))
                .collect();
            let mut best = attempt(cx, &lines, &all)?;
            if best.is_none() {
                let mut fits: Vec<usize> = Vec::new();
                for &k in &all {
                    let with: Vec<usize> = fits.iter().copied().chain([k]).collect();
                    match attempt(cx, &lines, &with)? {
                        Some(found) => {
                            best = Some(found);
                            fits = with;
                        }
                        None => blocked.extend(lines.tracks(k)),
                    }
                }
            }
            let Some((plan, pushed)) = best else {
                continue;
            };
            if plan == Plan::default() {
                continue;
            }
            stale.extend(lines.all_tracks());
            changed = true;
            write(cx, plan, &pushed, out)?;
        }
        if !changed {
            break;
        }
    }
    out.blocked
        .extend(blocked.into_iter().filter(|t| !out.deleted.contains(t)));
    Ok(())
}

/// The bodies `which` of `lines` laid again with their neighbours pushed; `None` where they
/// can't be.
fn attempt(
    cx: &Context<'_>,
    lines: &retrace::pair::Coupled,
    which: &[usize],
) -> Result<Option<(Plan, Vec<Pushed>)>, CommandError> {
    let board = pcb(cx)?;
    let Some(plan) = lines.plan(board, which) else {
        return Ok(None);
    };
    if plan == Plan::default() {
        return Ok(Some((plan, Vec::new())));
    }
    // Only narrower, every centreline where it was: that needs no room.
    let narrows = plan.created.is_empty()
        && plan.modified.iter().all(|t| {
            board.track(t.uuid).is_some_and(|was| {
                let back = |g: &TrackGeometry| crate::route::bends::reversed(g);
                let same = was.geometry == t.geometry || was.geometry == back(&t.geometry);
                same && t.width <= was.width
            })
        });
    if narrows {
        return Ok(Some((plan, Vec::new())));
    }
    let copper = board_copper(cx)?;
    Ok(retrace::push(&copper, board, &plan)
        .ok()
        .map(|pushed| (plan, pushed)))
}
