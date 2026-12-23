//! Which path each obstacle mode finds,
//! before `propose` checks it, clips it and splits it for look-ahead.
//!
//! - `walkaround` walks round everything; `push` shoves (with its fallback chain in
//!   [`push`](super::push), the walk-around on the share of the budget the push leaves); `stop`, `ignore` and `highlight` take the corner path as is.
//! - `hug_push` walks round first and pushes only where that finds no path. There is no
//!   detour limit: a long way round still beats a push.
//! - `auto` works out both the walk-around and the push on the current Layer and takes
//!   the one with the shorter total route ([`cost`]).
//! - `auto_multilayer` also tries each of the request's Layer changes, a Via at the last
//!   placed point and `auto` on the Layer beyond, each change costing
//!   [`LAYER_CHANGE_PENALTY`]. The Track Tool makes the change; `pcb.track.route` only
//!   reports it ([`Request::change_layer`]).
//!
//! Every run here takes its work from the move's one budget.

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, Uuid};
use reda_router::Budget;

use super::{
    FallbackReason, FellBack, LAYER_CHANGE_PENALTY, LayerChange, Leg, ObstacleMode, Pushed,
    Request, Step, push, walk_around,
};
use crate::copper::Copper;

/// The path a mode found and what goes with it, before `propose` checks it.
#[derive(Clone, Debug)]
pub(super) struct Found {
    /// From the request's start to the cursor (or the last point reached).
    pub path: Vec<Point>,
    /// Every neighbour moved relative to the board once the path is placed.
    pub pushed: Vec<Pushed>,
    pub fell_back: Option<FellBack>,
    /// `auto_multilayer`'s Layer change at the start: `path` runs on its Layer.
    pub via: Option<LayerChange>,
    /// The Layer `auto_multilayer` would have changed to, when it may only report it.
    pub shorter_on: Option<Uuid>,
    /// Auto-shrink: each segment's width; empty when all have the route's.
    pub widths: Vec<Nm>,
}

impl Found {
    pub fn of(path: Vec<Point>, pushed: Vec<Pushed>) -> Found {
        Found {
            path,
            pushed,
            fell_back: None,
            via: None,
            shorter_on: None,
            widths: Vec::new(),
        }
    }

    /// The corner path, clipped later at its last clear point: the fallback to `stop`.
    pub fn stopped(corners: &[Point], r: &Request, reason: FallbackReason) -> Found {
        Found {
            fell_back: Some(FellBack {
                to: ObstacleMode::Stop,
                reason,
            }),
            ..Found::of(corners.to_vec(), r.moved.clone())
        }
    }

    /// What the path costs: the total route (see [`cost`]), with the penalty of a Layer
    /// change.
    fn cost(&self, pcb: &PcbDocument) -> f64 {
        cost(pcb, &self.path, &self.pushed) + self.penalty()
    }

    /// The route's own length, with the penalty of a Layer change.
    pub fn route_length(&self) -> f64 {
        length(&self.path) + self.penalty()
    }

    fn penalty(&self) -> f64 {
        if self.via.is_some() {
            LAYER_CHANGE_PENALTY.0 as f64
        } else {
            0.0
        }
    }
}

/// What the chosen mode finds for `r` along `corners`, its work out of `budget`.
pub(super) fn run(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    corners: &[Point],
    budget: &mut Budget,
) -> Found {
    let moved = || r.moved.clone();
    match r.mode {
        ObstacleMode::Walkaround => match walk_around(copper, pcb, r, steps, ends, corners, budget)
        {
            Ok(path) => Found::of(path, moved()),
            Err(reason) => Found::stopped(corners, r, reason),
        },
        ObstacleMode::Push => push::push(copper, pcb, r, steps, ends, corners, budget),
        ObstacleMode::HugPush => match walk_around(copper, pcb, r, steps, ends, corners, budget) {
            Ok(path) => Found::of(path, moved()),
            Err(_) => match push::attempt(copper, pcb, r, steps, ends, corners, budget) {
                Ok((path, pushed)) => Found::of(path, pushed),
                Err(reason) => Found::stopped(corners, r, reason),
            },
        },
        ObstacleMode::Auto => match auto(copper, pcb, r, steps, ends, corners, budget) {
            Ok(found) => found,
            Err(reason) => Found::stopped(corners, r, reason),
        },
        ObstacleMode::AutoMultilayer => multilayer(copper, pcb, r, steps, ends, corners, budget),
        ObstacleMode::Stop | ObstacleMode::Ignore | ObstacleMode::Highlight => {
            Found::of(corners.to_vec(), moved())
        }
    }
}

/// `auto` on `r`'s Layer: the walk-around and the push, the one with the shorter total
/// route (the walk-around on a tie, as it moves nothing). A path that needs no detour is
/// taken at once. Fails only when both do: for lack of budget if either ran out.
fn auto(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    corners: &[Point],
    budget: &mut Budget,
) -> Result<Found, FallbackReason> {
    let walked = walk_around(copper, pcb, r, steps, ends, corners, budget)
        .map(|path| Found::of(path, r.moved.clone()));
    if walked.as_ref().is_ok_and(|w| w.path == corners) {
        return walked;
    }
    let pushed = push::attempt(copper, pcb, r, steps, ends, corners, budget)
        .map(|(path, pushed)| Found::of(path, pushed));
    match (walked, pushed) {
        (Ok(w), Ok(p)) => Ok(if p.cost(pcb) < w.cost(pcb) { p } else { w }),
        (Ok(found), Err(_)) | (Err(_), Ok(found)) => Ok(found),
        (Err(a), Err(b)) => Err(
            if a == FallbackReason::Budget || b == FallbackReason::Budget {
                FallbackReason::Budget
            } else {
                FallbackReason::Blocked
            },
        ),
    }
}

/// `auto_multilayer`: `auto` here, and `auto` beyond each Layer change whose Via keeps the
/// rules; the cheapest, each change costing [`LAYER_CHANGE_PENALTY`]. A Layer is tried
/// only when the route here is longer than the corner path by more than the penalty, as
/// no route beyond a Via can be shorter than that.
fn multilayer(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    corners: &[Point],
    budget: &mut Budget,
) -> Found {
    let here = auto(copper, pcb, r, steps, ends, corners, budget);
    let least = length(corners) + LAYER_CHANGE_PENALTY.0 as f64;
    let here_cost = here.as_ref().map_or(f64::INFINITY, |f| f.cost(pcb));
    let mut best: Option<Found> = None;
    if here_cost > least {
        for change in &r.layer_changes {
            let Some(change) = set_out(copper, pcb, r, steps, ends, change) else {
                continue;
            };
            let (beyond, steps, ends) = across(r, steps, ends, &change);
            // Staggered Vias move the route's start on to the chain's last centre.
            let from = beyond.start;
            let beyond_corners = if from == r.start {
                corners.to_vec()
            } else {
                super::corner_path(from, r.cursor, r.corner, r.posture)
            };
            let Ok(found) = auto(copper, pcb, &beyond, &steps, &ends, &beyond_corners, budget)
            else {
                continue;
            };
            let found = Found {
                via: Some(change),
                ..found
            };
            let cost = found.cost(pcb);
            if cost < here_cost && best.as_ref().is_none_or(|b| cost < b.cost(pcb)) {
                best = Some(found);
            }
        }
    }
    let here = here.unwrap_or_else(|reason| Found::stopped(corners, r, reason));
    match best {
        Some(found) if r.change_layer => found,
        Some(found) => Found {
            shorter_on: found.via.map(|c| c.to_layer),
            ..here
        },
        None => here,
    }
}

/// The request, placed steps and Track ends as they are once `change`'s Vias are placed
/// from `r.start` (a Via Stack there, or Staggered Vias as its `chain` sets them out): the
/// route goes on from the last centre on the Via's Layer, at its width, in `auto`.
pub(super) fn across(
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    change: &LayerChange,
) -> (Request, Vec<Step>, Vec<(Uuid, Point)>) {
    let leg = if r.leg.is_empty() {
        vec![r.start]
    } else {
        r.leg.clone()
    };
    let placed_here = leg.len() > 1;
    let mut steps = steps.to_vec();
    steps.push(Step::Leg(Leg {
        layer: r.layer,
        width: r.width,
        points: leg,
        arcs: r.leg_arcs.clone(),
    }));
    let chain = change.chain_at(r.start);
    steps.extend(chain.steps());
    let mut ends = ends.to_vec();
    if placed_here {
        ends.push((r.layer, r.start));
    }
    ends.extend(chain.join_ends());
    let end = chain.end();
    ends.push((change.to_layer, end));
    let narrowest = if placed_here {
        Some(r.narrowest.map_or(r.width, |n| n.min(r.width)))
    } else {
        r.narrowest
    };
    let beyond = Request {
        mode: if r.mode == ObstacleMode::AutoMultilayer {
            ObstacleMode::Auto
        } else {
            r.mode
        },
        layer: change.to_layer,
        width: change.width,
        start: end,
        leg: vec![end],
        leg_arcs: Vec::new(),
        narrowest,
        layer_changes: Vec::new(),
        ..r.clone()
    };
    (beyond, steps, ends)
}

/// `change` set out at `r.start` as `r.via_stagger` says, when its Vias and joining Tracks
/// keep the Track Tool's rules: clearance to other copper (pushed neighbours in their new
/// places), Keepouts and board edges. `None` when they don't, or a split stack finds no
/// clear direction.
fn set_out(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    change: &LayerChange,
) -> Option<LayerChange> {
    let mut ends = ends.to_vec();
    ends.push((r.layer, r.start));
    let leg = if r.leg.is_empty() {
        vec![r.start]
    } else {
        r.leg.clone()
    };
    let chain = super::set_out(
        copper,
        pcb,
        &super::Change {
            at: r.start,
            from: r.layer,
            arriving: super::arriving(steps, &leg),
            net: r.net,
            members: &change.members,
            stagger: r.via_stagger,
            ignore: &r.ignore,
            moved: &r.moved,
            ends: &ends,
            earlier: steps,
            violates: false,
        },
        &|layer| change.width_on(layer),
    )
    .ok()?;
    ends.push((change.to_layer, chain.end()));
    let hits = chain.obstacles(copper, pcb, r.net, (&r.ignore, &r.moved), &ends, true);
    let clear = hits.is_empty() && !chain.crowds(pcb, r.net, steps, true);
    clear.then(|| LayerChange {
        chain: chain.is_staggered().then_some(chain),
        ..change.clone()
    })
}

/// The total route a mode's result gives, in nanometres: the route's own length plus the
/// length each pushed neighbour gains over its place on the board, an arc measured along its
/// curve. So a push that bends a
/// long detour into its neighbours loses to a short walk-around, and a long walk-around
/// loses to a push that barely moves a neighbour.
pub(super) fn cost(pcb: &PcbDocument, path: &[Point], pushed: &[Pushed]) -> f64 {
    let more: f64 = pushed
        .iter()
        .map(|line| {
            let before = super::smoothing::board_points(pcb, line).unwrap_or_default();
            gained(line, &before)
        })
        .sum();
    length(path) + more
}

/// How much longer pushed `line` is than on the board, where its corners are `before`.
fn gained(line: &Pushed, before: &[Point]) -> f64 {
    let along = |points: &[Point], bends: &[super::Bend]| -> f64 {
        let pieces = super::bends::pieces(points, bends);
        pieces.iter().map(super::bends::length).sum()
    };
    along(&line.points, &line.bends) - along(before, &line.board_bends)
}

pub(super) fn length(points: &[Point]) -> f64 {
    points.windows(2).map(|w| distance(w[0], w[1])).sum()
}

pub(super) fn distance(a: Point, b: Point) -> f64 {
    ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64)
}
