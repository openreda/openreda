//! A copper drag in `push`: the dragged
//! copper, as a drag's [`Plan`] leaves it, is the head, and `reda-router`'s shove moves
//! the unlocked other-Net lines in its way, as a route's push does, with the Vias and
//! T-junctions `pcb.route.push_vias` lets it move.
//!
//! - **The head** is every Track the plan changes or adds, every Via it moves, and each
//!   Free Pad it moves as the disc round the Pad's copper. The head never moves: a drag
//!   has no path to find again, so where the shove meets what can't move the push fails
//!   and the drag keeps its last good position.
//! - **The board** has the dragged copper's old places left out.
//! - **Every pushed line and the head** are then checked with the Track Tool's own rules
//!   against the board with the pushed lines in their new places, as a route's push is.
//! - **Smoothing** runs last, as in routing. The route's value (`pcb.route.smoothing`)
//!   smooths the dragged copper with the grabbed piece held where the pointer put it:
//!   `weak` takes needless corners out of what the drag changed, and `strong` also out of
//!   the rest of each dragged line on the board, up to its joints (a Pad, a Via, a
//!   T-junction, a width change). The neighbours' value
//!   (`pcb.route.smoothing_neighbours`) then smooths the pushed lines against the dragged
//!   copper as it now runs.
//!
//! Everything comes out of one work budget, as a move of the Track Tool does: the push may
//! take [`PUSH_SHARE_PERCENT`](super::PUSH_SHARE_PERCENT) of it, and smoothing the rest.

use reda_model::geom::grown::Shape;
use reda_model::geom::{Nm, Point};
use reda_model::{PadKind, PcbDocument, Side, Track, TrackGeometry, Uuid};
use reda_router::{
    Budget, Head, ItemId, LayerSpan, Line, OutOfSteps, Path, Piece, ShoveError, Via,
    shove_preferring,
};
use serde_json::Value;

use super::board::{Laid, RouteBoard};
use super::push::{self, Moved};
use super::tally::Tally;
use super::{FallbackReason, Pushed, Request, SmoothingOptions};
use crate::copper::shape::BoardShape as _;
use crate::copper::{Copper, Proposal};
use crate::drag::Plan;

/// What a push of a drag's copper did.
#[derive(Clone, Debug, PartialEq)]
pub struct DragPush {
    /// The drag, its copper smoothed; as given where the push gave no legal result.
    pub plan: Plan,
    /// Every neighbour moved off its board place, in its new shape; or why the push gave
    /// no legal result.
    pub pushed: Result<Vec<Pushed>, FallbackReason>,
    /// The work it took, in steps.
    pub steps: u64,
}

/// Pushes the other-Net lines in the way of `plan`'s copper aside, then smooths. `held`
/// are the points of the grabbed copper, which smoothing leaves where they are;
/// `smoothing` gives both smoothing values and the Pad entry stability; `previous` is the
/// last result of the same drag, the hint that keeps a pushed line on the side it was on.
pub fn push_drag(
    copper: &Copper,
    pcb: &PcbDocument,
    plan: &Plan,
    held: &[Point],
    smoothing: SmoothingOptions,
    previous: &[Pushed],
) -> DragPush {
    let mut budget = Budget::for_lines(1);
    let kept = budget.limit() / 100 * (100 - super::PUSH_SHARE_PERCENT);
    let mut moved = false;
    let pushed = budget.holding_back(kept, |share| {
        let joints = (smoothing.push_vias, &mut moved);
        match attempt(copper, pcb, plan, previous, smoothing, joints, share) {
            // With them fixed, as a route's push tries again.
            Err(FallbackReason::Blocked) if moved => attempt(
                copper,
                pcb,
                plan,
                previous,
                smoothing,
                (false, &mut moved),
                share,
            ),
            pushed => pushed,
        }
    });
    let mut plan = plan.clone();
    let pushed = pushed.map(|pushed| {
        super::drag_smooth::smooth(
            copper,
            pcb,
            &mut plan,
            held,
            &pushed,
            smoothing,
            &mut budget,
        );
        let hidden = plan.touched();
        let head = head_copper(pcb, &plan);
        let r = Request {
            smoothing,
            ..Request::new(
                Point::default(),
                Point::default(),
                Uuid::default(),
                Nm::ZERO,
                None,
            )
        };
        super::smoothing::neighbours_against(copper, pcb, &r, &head, &hidden, pushed, &mut budget)
    });
    DragPush {
        plan,
        pushed,
        steps: budget.used(),
    }
}

/// The Commands that write what was pushed: `pcb.track.set`, `.add` and `.delete`, and
/// `pcb.via.set` for a Via.
pub fn commit_pushed(pushed: &[Pushed]) -> Vec<Value> {
    pushed.iter().flat_map(push::commit_line).collect()
}

/// The shove and the check, out of `budget`. `joints` says whether Vias and T-junctions may
/// move, and is told whether the push tried to move one.
fn attempt(
    copper: &Copper,
    pcb: &PcbDocument,
    plan: &Plan,
    previous: &[Pushed],
    smoothing: SmoothingOptions,
    (joints, moved_joints): (bool, &mut bool),
    budget: &mut Budget,
) -> Result<Vec<Pushed>, FallbackReason> {
    let hidden = plan.touched();
    let overlay = Laid {
        lines: true,
        joints,
        moved: &[],
        placed: Vec::new(),
        pair: Vec::new(),
    };
    let board = RouteBoard::with(copper, pcb, &hidden, overlay);
    let head = head(&board, copper, pcb, plan).ok_or(FallbackReason::Blocked)?;
    let hint = |id: ItemId| {
        let line = board.line(id)?;
        let was = previous.iter().find(|p| p.key() == line.key())?;
        Some(was.points.clone())
    };
    let shoved = shove_preferring(&board, &head, &hint, budget);
    *moved_joints = board.moved_joints();
    let shoved = shoved.map_err(|e| match e {
        ShoveError::OutOfSteps => FallbackReason::Budget,
        ShoveError::Blocked { .. } => FallbackReason::Blocked,
    })?;
    let head_copper = head_copper(pcb, plan);
    let mut pushed = board
        .pushed(&shoved, &head_copper, &hidden, budget)
        .map_err(|_: OutOfSteps| FallbackReason::Budget)?
        .ok_or(FallbackReason::Blocked)?;
    let all: Vec<usize> = (0..pushed.len()).collect();
    let r = Request::new(
        Point::default(),
        Point::default(),
        Uuid::default(),
        Nm::ZERO,
        None,
    );
    let r = Request { smoothing, ..r };
    super::smoothing::clean_neighbours(copper, pcb, &r, &head_copper, &hidden, &mut pushed, &all);
    super::smoothing::round_off(
        copper,
        pcb,
        &r,
        &head_copper,
        &hidden,
        &mut pushed,
        &all,
        budget,
    )
    .map_err(|_: OutOfSteps| FallbackReason::Budget)?;
    let keeps = keeps_rules(copper, pcb, plan, &head_copper, &pushed, budget)
        .map_err(|_: OutOfSteps| FallbackReason::Budget)?;
    if keeps {
        Ok(pushed)
    } else {
        Err(FallbackReason::Blocked)
    }
}

/// The router's head for `plan`'s copper; `None` where some of it is on no copper Layer.
fn head(board: &RouteBoard<'_>, copper: &Copper, pcb: &PcbDocument, plan: &Plan) -> Option<Head> {
    let mut head = Head {
        lines: Vec::new(),
        vias: Vec::new(),
    };
    for chain in chains(copper, plan) {
        let first = chain[0];
        let mut path = path_of(&first.0.geometry, first.1);
        for &(t, forward) in &chain[1..] {
            path.pieces.extend(path_of(&t.geometry, forward).pieces);
        }
        head.lines.push(Line {
            id: None,
            net: board.net(first.0.net),
            layer: board.layer(first.0.layer)?,
            width: first.0.width,
            path,
        });
    }
    for v in &plan.vias {
        let d = v.diameter;
        let diameter = d
            .start
            .max(d.middle.unwrap_or(Nm::ZERO))
            .max(d.end.unwrap_or(Nm::ZERO));
        let via = Via {
            id: None,
            net: board.net(v.net),
            at: v.at,
            diameter,
            span: LayerSpan {
                from: board.layer(v.span.from)?,
                to: board.layer(v.span.to)?,
            },
        };
        head.vias.push((via, Vec::new()));
    }
    for p in &plan.free_pads {
        let Some((from, to)) = pad_layers(pcb, p) else {
            continue;
        };
        let via = Via {
            id: None,
            net: board.net(p.net),
            at: p.at,
            diameter: pad_disc(p),
            span: LayerSpan {
                from: board.layer(from)?,
                to: board.layer(to)?,
            },
        };
        head.vias.push((via, Vec::new()));
    }
    Some(head)
}

/// The copper Layers a Free Pad's copper spans, as the first and last; `None` for a bare
/// hole.
fn pad_layers(pcb: &PcbDocument, p: &reda_model::FreePad) -> Option<(Uuid, Uuid)> {
    let layers: Vec<Uuid> = pcb.copper_layers().map(|l| l.uuid).collect();
    let (top, bottom) = (*layers.first()?, *layers.last()?);
    match p.kind {
        PadKind::NonPlated => None,
        PadKind::Smd if p.side == Some(Side::Bottom) => Some((bottom, bottom)),
        PadKind::Smd => Some((top, top)),
        _ => Some((top, bottom)),
    }
}

/// The diameter of the disc round a Free Pad's copper, about its anchor: a push keeps clear
/// of this disc, which holds the Pad whatever its shape.
fn pad_disc(p: &reda_model::FreePad) -> Nm {
    let reach = |w: Nm, h: Nm| (w.0 as f64).hypot(h.0 as f64);
    let mut size = reach(p.width, p.height);
    for other in [&p.middle, &p.bottom].into_iter().flatten() {
        size = size.max(reach(other.width, other.height));
    }
    let offset = p
        .offset
        .map_or(0.0, |o| 2.0 * (o.x.0 as f64).hypot(o.y.0 as f64));
    Nm((size + offset).ceil() as i64)
}

/// `geometry` as a path from its start (`forward`) or from its end.
fn path_of(geometry: &TrackGeometry, forward: bool) -> Path {
    match (*geometry, forward) {
        (TrackGeometry::Line { from, to }, true) => Path::through(&[from, to]),
        (TrackGeometry::Line { from, to }, false) => Path::through(&[to, from]),
        (TrackGeometry::Arc { from, to, sweep }, true) => Path {
            start: from,
            pieces: vec![Piece::Arc { to, sweep }],
        },
        (TrackGeometry::Arc { from, to, sweep }, false) => Path {
            start: to,
            pieces: vec![Piece::Arc {
                to: from,
                sweep: reda_model::geom::Millideg(-sweep.0),
            }],
        },
    }
}

/// The plan's Tracks joined end to end into chains, each Track with whether it runs
/// forward along its chain. Tracks join where two of one Layer, Net and width meet and no
/// third plan Track does. A chain starts where it joins copper the drag leaves on the
/// board, where it can: the shove keeps a pushed line from wrapping round a head line's
/// start, as a route's start is held, and leaves its far end free to be gone round.
fn chains<'p>(copper: &Copper, plan: &'p Plan) -> Vec<Vec<(&'p Track, bool)>> {
    let tracks: Vec<&Track> = plan.modified.iter().chain(&plan.created).collect();
    let touched = plan.touched();
    let meeting = |at: Point, layer: Uuid| -> Vec<usize> {
        (0..tracks.len())
            .filter(|&i| {
                let (a, b) = tracks[i].geometry.ends();
                tracks[i].layer == layer && (a == at || b == at)
            })
            .collect()
    };
    let joins = |i: usize, at: Point| -> Option<usize> {
        let here = meeting(at, tracks[i].layer);
        let [x, y] = here[..] else {
            return None;
        };
        let j = if x == i { y } else { x };
        let same = |t: &Track| (t.layer, t.net, t.width);
        (same(tracks[i]) == same(tracks[j])).then_some(j)
    };
    let anchored = |t: &Track, at: Point| {
        (copper.items_at(t.layer, at).into_iter())
            .any(|item| copper.net(item) == t.net && !touched.contains(&item.object()))
    };
    let mut used = vec![false; tracks.len()];
    let mut out = Vec::new();
    for i in 0..tracks.len() {
        if used[i] {
            continue;
        }
        // Back to the chain's first Track from `i`.
        let (mut first, mut free) = (i, tracks[i].geometry.ends().0);
        let mut seen = vec![i];
        while let Some(j) = joins(first, free) {
            if seen.contains(&j) {
                break;
            }
            seen.push(j);
            let (a, b) = tracks[j].geometry.ends();
            free = if a == free { b } else { a };
            first = j;
        }
        // Then forward from that end.
        let mut chain = Vec::new();
        let (mut at, mut k) = (free, first);
        loop {
            used[k] = true;
            let (a, b) = tracks[k].geometry.ends();
            let forward = a == at;
            chain.push((tracks[k], forward));
            at = if forward { b } else { a };
            match joins(k, at) {
                Some(j) if !used[j] => k = j,
                _ => break,
            }
        }
        let start = free;
        let first_track = chain[0].0;
        let (last, last_forward) = *chain.last().expect("a chain has a Track");
        let end = if last_forward {
            last.geometry.ends().1
        } else {
            last.geometry.ends().0
        };
        if !anchored(first_track, start) && anchored(last, end) {
            chain.reverse();
            for link in &mut chain {
                link.1 = !link.1;
            }
        }
        out.push(chain);
    }
    out
}

/// The dragged copper as `(layer, net, shape)`, which pushed lines keep clear of.
fn head_copper(pcb: &PcbDocument, plan: &Plan) -> Vec<(Uuid, Option<Uuid>, Shape)> {
    let mut out = Vec::new();
    for t in plan.modified.iter().chain(&plan.created) {
        out.push((t.layer, t.net, Shape::track(&t.geometry, t.width)));
    }
    for v in &plan.vias {
        let (pieces, _) = via_proposal(v).pieces(pcb);
        out.extend(
            pieces
                .into_iter()
                .map(|(layer, shape)| (layer, v.net, shape)),
        );
    }
    for p in &plan.free_pads {
        let proposal = Proposal::Pad {
            pad: Box::new(p.clone()),
            omitted: Vec::new(),
        };
        let pieces = proposal.pieces(pcb).0.into_iter();
        out.extend(
            pieces
                .filter(|(layer, _)| proposal.has_land(*layer))
                .map(|(layer, shape)| (layer, p.net, shape)),
        );
    }
    out
}

fn via_proposal(v: &reda_model::Via) -> Proposal {
    Proposal::Via {
        span: v.span,
        omitted: Vec::new(),
        at: v.at,
        diameter: v.diameter,
        hole: v.hole,
        net: v.net,
    }
}

/// Whether the dragged copper and every pushed line keep the Track Tool's rules on the
/// board with the dragged copper and the pushed lines in their new places.
fn keeps_rules(
    copper: &Copper,
    pcb: &PcbDocument,
    plan: &Plan,
    head: &[(Uuid, Option<Uuid>, Shape)],
    pushed: &[Pushed],
    budget: &mut Budget,
) -> Result<bool, OutOfSteps> {
    let tally = Tally::default();
    let moved = Moved::of(pushed);
    let hidden: Vec<Uuid> = plan
        .touched()
        .into_iter()
        .chain(moved.hidden.clone())
        .collect();
    for t in plan.modified.iter().chain(&plan.created) {
        let track = (t.layer, t.width, t.net);
        let clear = super::check_geometry(copper, pcb, track, &hidden, &t.geometry, &tally)
            .is_empty()
            && moved
                .shape_hits(pcb, track, &Shape::track(&t.geometry, t.width), &tally)
                .is_empty();
        tally.pay(budget)?;
        if !clear {
            return Ok(false);
        }
    }
    for v in &plan.vias {
        let proposal = via_proposal(v);
        tally.tests(super::tally::CHECK_STEPS);
        let clear = copper.clearance(pcb, &proposal, &hidden).is_empty()
            && moved.via_hits(pcb, &proposal).is_empty();
        tally.pay(budget)?;
        if !clear {
            return Ok(false);
        }
    }
    for p in &plan.free_pads {
        tally.tests(super::tally::CHECK_STEPS);
        let clear = crate::drag::stop::pad_hits(pcb, copper, p, &hidden).is_empty()
            && moved.via_hits(pcb, &copper.propose_pad(pcb, p)).is_empty();
        tally.pay(budget)?;
        if !clear {
            return Ok(false);
        }
    }
    if crate::drag::stop::crowds_itself(pcb, plan) {
        return Ok(false);
    }
    let touched = plan.touched();
    for (i, line) in pushed.iter().enumerate() {
        if line.via.is_some() {
            let clear = push::via_clear(copper, pcb, head, &touched, pushed, i, &tally);
            tally.pay(budget)?;
            if !clear {
                return Ok(false);
            }
            continue;
        }
        let track = (line.layer, line.width, line.net);
        let bad = push::gains_micro_segment(pcb, line, &tally)
            || push::gains_bad_end(copper, pushed, i, &touched, &tally)
            || super::smoothing::gains_sharp_join(
                pcb,
                line,
                &super::smoothing::board_points(pcb, line).unwrap_or_default(),
            );
        tally.pay(budget)?;
        if bad {
            return Ok(false);
        }
        let others = Moved::of(
            &pushed
                .iter()
                .filter(|p| p.key() != line.key())
                .cloned()
                .collect::<Vec<_>>(),
        );
        for g in &line.pieces() {
            let shape = Shape::track(g, line.width);
            let clear = super::check_geometry(copper, pcb, track, &hidden, g, &tally).is_empty()
                && others.shape_hits(pcb, track, &shape, &tally).is_empty()
                && !push::too_close(pcb, track, shape, head, &tally);
            tally.pay(budget)?;
            if !clear {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
