//! The `push` obstacle mode: the route goes where the cursor leads and moves unlocked
//! other-Net Tracks aside, walking round only what can't move.
//!
//! - The corner path is first walked round fixed copper only: Pads, fixed Vias, Zones'
//!   outlines that forbid copper, Keepouts, locked Tracks, arcs, board edges and the
//!   route's own copper.
//! - Then `reda-router`'s shove moves the lines in its way. The board names each movable
//!   Track as its whole line, from joint to joint, so a pushed line keeps both ends: a
//!   Track's end on a Pad never moves. With `pcb.route.push_vias` on, a Via or a
//!   T-junction makes way too, with every line on it. Where that gives no result the push
//!   is tried again with them fixed, on what is left of its budget.
//! - Every pushed line and the route are then checked with the Track Tool's own rules
//!   (clearance, `edge_clearance`, Keepouts, the Net Tie rule) against the board with the
//!   pushed lines in their new places, the route's placed copper included.
//! - A push that fails, or runs out of its share of the move's work budget, falls back to
//!   `walkaround` on the rest of that budget, and a walk-around that fails to a clipped
//!   `stop`; `fell_back` says which and why.
//!
//! [`Moved`] is the overlay of pushed lines that every check lays over the Copper index,
//! and [`commit_line`] writes a pushed line as `pcb.track.set`, `.add` and `.delete`, and a
//! pushed Via as `pcb.via.set`.

use std::cell::RefCell;

use reda_model::geom::grown::Shape;
use reda_model::geom::{Bounds, Nm, Point};
use reda_model::{PcbDocument, RuleField, RuleKind, TrackGeometry, Uuid};
use reda_router::collide::breaches_budgeted;
use reda_router::{
    Board, Budget, Head, Item as RouterItem, ItemId, ItemShape, Layer, Line, OutOfSteps, Path,
    ShoveError, WalkError, shove_preferring_in, walk_around_in,
};
use serde_json::{Value, json};

use super::board::{Laid, RouteBoard};
use super::modes::Found;
use super::tally::Tally;
use super::{
    CornerMode, FallbackReason, FellBack, ObstacleMode, Pushed, Request, Step, check,
    check_geometry, point, walk,
};
use crate::copper::shape::BoardShape as _;
use crate::copper::{ClearanceHit, Copper, Item, Proposal};
use crate::rules::resolve;

/// The share of the move's one budget a push may spend, in percent.
/// The push stops when only the rest is
/// left, so its fallback walk-around always has that rest to work with, and the two
/// together never take more than the one budget.
pub const PUSH_SHARE_PERCENT: u64 = 75;

/// The `push` path for `r`, every neighbour moved once it is placed, and what the mode fell
/// back to if the push did not work. The push takes at most [`PUSH_SHARE_PERCENT`] of
/// `budget`; its fallback to `walkaround` works on what is left.
pub(super) fn push(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    corners: &[Point],
    budget: &mut Budget,
) -> Found {
    let held = budget.limit() / 100 * (100 - PUSH_SHARE_PERCENT);
    let pushed = budget.holding_back(held, |share| {
        attempt(copper, pcb, r, steps, ends, corners, share)
    });
    match pushed {
        Ok((path, pushed)) => Found::of(path, pushed),
        Err(reason) => match super::walk_around(copper, pcb, r, steps, ends, corners, budget) {
            Ok(path) => Found {
                fell_back: Some(FellBack {
                    to: ObstacleMode::Walkaround,
                    reason,
                }),
                ..Found::of(path, r.moved.clone())
            },
            Err(reason) => Found::stopped(corners, r, reason),
        },
    }
}

/// One push of `r`'s head along `corners`: the path and every neighbour moved, or why it
/// did not work. The work comes out of `budget`.
pub(super) fn attempt(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    corners: &[Point],
    budget: &mut Budget,
) -> Result<(Vec<Point>, Vec<Pushed>), FallbackReason> {
    let leg: Vec<(Point, Point, Nm)> = r.leg.windows(2).map(|w| (w[0], w[1], r.width)).collect();
    let placed = route_copper(copper, pcb, r, steps, ends, &leg);
    let mut moved_joints = false;
    let first = try_push(
        copper,
        pcb,
        r,
        placed.clone(),
        corners,
        (r.smoothing.push_vias, &mut moved_joints),
        budget,
    );
    match first {
        Err(FallbackReason::Blocked) if moved_joints => {
            let fixed = (false, &mut moved_joints);
            try_push(copper, pcb, r, placed, corners, fixed, budget)
        }
        _ => first,
    }
}

/// The route's own copper, as `(layer, net, shape)`: its earlier legs and Vias from
/// `steps`, and `current`, its segments `(from, to, width)` on `r.layer` beyond them.
pub(super) fn route_copper(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    current: &[(Point, Point, Nm)],
) -> Vec<(Uuid, Option<Uuid>, Shape)> {
    let mut out = Vec::new();
    for step in steps {
        if let Step::Leg(l) = step {
            for w in l.points.windows(2) {
                out.push((l.layer, r.net, segment(w[0], w[1], l.width)));
            }
        }
    }
    for &(from, to, width) in current {
        out.push((r.layer, r.net, segment(from, to, width)));
    }
    for step in steps {
        if let Step::Via(at, members) = step {
            for member in members {
                let proposal = copper.propose_via(pcb, *at, r.net, *member, ends);
                let (pieces, _) = proposal.pieces(pcb);
                out.extend(
                    pieces
                        .into_iter()
                        .filter(|(layer, _)| proposal.has_land(*layer))
                        .map(|(layer, shape)| (layer, r.net, shape)),
                );
            }
        }
    }
    out
}

/// The head walked round fixed copper, then shoved through what can move, and checked.
/// `joints` says whether Vias and T-junctions may move, and is told whether the push tried
/// to move one.
fn try_push(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    placed: Vec<(Uuid, Option<Uuid>, Shape)>,
    corners: &[Point],
    (joints, moved_joints): (bool, &mut bool),
    budget: &mut Budget,
) -> Result<(Vec<Point>, Vec<Pushed>), FallbackReason> {
    let overlay = Laid {
        lines: true,
        joints,
        moved: &r.moved,
        placed: placed.clone(),
        pair: super::board::pair_of(r),
    };
    let board = RouteBoard::with(copper, pcb, &r.ignore, overlay);
    let layer = board.layer(r.layer).ok_or(FallbackReason::Blocked)?;
    let line = |points: &[Point]| Line {
        id: None,
        net: board.net(r.net),
        layer,
        width: r.width,
        path: Path::through(points),
    };
    let fixed = Fixed(&board);
    let out_of_steps = |_: OutOfSteps| FallbackReason::Budget;
    let path = if clear_of(&fixed, &line(corners).item(), budget).map_err(out_of_steps)? {
        corners.to_vec()
    } else {
        let dirs = walk::directions(r.corner);
        let walked = walk_around_in(&fixed, &line(corners), dirs, budget).map_err(|e| match e {
            WalkError::OutOfSteps => FallbackReason::Budget,
            WalkError::NoPath { .. } => FallbackReason::Blocked,
        })?;
        let points = walked.path.flattened().0;
        let points = if r.corner.straight() == CornerMode::Deg45 {
            // A cut the budget can't pay for is not made, and the push then runs out.
            let paying = RefCell::new(&mut *budget);
            walk::corners_45(points, &|a, b| {
                let mut budget = paying.borrow_mut();
                clear_of(&fixed, &line(&[a, b]).item(), &mut budget) == Ok(true)
            })
        } else {
            points
        };
        // As in the walk-around: a walk round a hull it only just reaches steps out by a
        // few µm, and hugging short corners leaves partial steps, which DRC flags as
        // micro-segments. They go here, unpaid, and a walk that keeps one fails.
        let unpaid =
            |a, b| clear_of(&fixed, &line(&[a, b]).item(), &mut Budget::new(u64::MAX)) == Ok(true);
        let points = super::smoothing::clean_route(pcb, r, &points, &unpaid);
        if super::smoothing::has_micro_segment(pcb, r.net, &points) {
            return Err(FallbackReason::Blocked);
        }
        points
    };
    // The hint: each line's shape in the previous result, found by its first Track.
    let previous = |id: ItemId| {
        let line = board.line(id)?;
        let last = r.previous.as_ref()?;
        let was = last.pushed.iter().find(|p| p.key() == line.key())?;
        Some(was.points.clone())
    };
    let head = Head::single(line(&path));
    let dirs = walk::push_directions(r.corner);
    let shoved = shove_preferring_in(&board, &head, &previous, dirs, budget);
    *moved_joints = board.moved_joints();
    let shoved = shoved.map_err(|e| match e {
        ShoveError::OutOfSteps => FallbackReason::Budget,
        ShoveError::Blocked { .. } => FallbackReason::Blocked,
    })?;
    let route: Vec<(Uuid, Option<Uuid>, Shape)> = path
        .windows(2)
        .map(|w| (r.layer, r.net, segment(w[0], w[1], r.width)))
        .chain(placed.iter().cloned())
        .collect();
    let mut pushed = r.moved.clone();
    let mut changed = Vec::new();
    let moved = board
        .pushed(&shoved, &route, &[], budget)
        .map_err(out_of_steps)?
        .ok_or(FallbackReason::Blocked)?;
    for entry in moved {
        match pushed.iter().position(|p| p.key() == entry.key()) {
            Some(i) => {
                pushed[i] = entry;
                changed.push(i);
            }
            None => {
                changed.push(pushed.len());
                pushed.push(entry);
            }
        }
    }
    // A push that only just reaches a line jogs it by a few nanometres: such
    // micro-segments go before the check refuses them.
    super::smoothing::clean_neighbours(copper, pcb, r, &route, &[], &mut pushed, &changed);
    super::smoothing::round_off(copper, pcb, r, &route, &[], &mut pushed, &changed, budget)
        .map_err(out_of_steps)?;
    if keeps_rules(copper, pcb, r, &placed, &path, &pushed, budget).map_err(out_of_steps)? {
        Ok((path, pushed))
    } else {
        Err(FallbackReason::Blocked)
    }
}

/// The board with only what a push can't move: what the head walks round first.
struct Fixed<'b, 'a>(&'b RouteBoard<'a>);

impl Fixed<'_, '_> {
    fn movable(&self, item: &RouterItem, budget: &mut Budget) -> Result<bool, OutOfSteps> {
        let Some(id) = item.id else {
            return Ok(false);
        };
        Ok(match item.shape {
            ItemShape::Track { .. } => !self.0.is_fixed(id),
            _ => self.0.joint_of(id, budget)?.is_some(),
        })
    }
}

impl Board for Fixed<'_, '_> {
    fn near(
        &self,
        layer: Layer,
        area: Bounds,
        budget: &mut Budget,
    ) -> Result<Vec<RouterItem>, OutOfSteps> {
        let mut fixed = Vec::new();
        for item in self.0.near(layer, area, budget)? {
            if !self.movable(&item, budget)? {
                fixed.push(item);
            }
        }
        Ok(fixed)
    }

    fn is_fixed(&self, _: ItemId) -> bool {
        true
    }

    fn clearance(&self, a: &RouterItem, b: &RouterItem) -> Option<Nm> {
        self.0.clearance(a, b)
    }
}

/// Whether `item` keeps clear of everything `board` names near it, by the exact test. The
/// work comes out of `budget`.
fn clear_of(
    board: &impl Board,
    item: &RouterItem,
    budget: &mut Budget,
) -> Result<bool, OutOfSteps> {
    let ItemShape::Track { path, width } = &item.shape else {
        return Ok(false);
    };
    let half = Nm(width.0 / 2 + 1);
    let b = Bounds::of_points(path.flattened().0).expect("a path has points");
    let area = Bounds {
        min: Point::new(b.min.x - half, b.min.y - half),
        max: Point::new(b.max.x + half, b.max.y + half),
    };
    for other in board.near(item.layer, area, budget)? {
        if let Some(c) = board.clearance(item, &other)
            && breaches_budgeted(item, &other, c, budget)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `points` with repeats and corners that do not turn left out, and folded where the
/// line runs straight back over itself: a shove that carries a line round the route and
/// back over its own end lays that stretch once, with no 0° hairpin. Its ends stay.
pub(super) fn tidy(mut points: Vec<Point>) -> Vec<Point> {
    points.dedup();
    let mut i = 1;
    while i + 1 < points.len() {
        let (a, b, c) = (points[i - 1], points[i], points[i + 1]);
        let (u, v) = (
            (i128::from(b.x.0 - a.x.0), i128::from(b.y.0 - a.y.0)),
            (i128::from(c.x.0 - b.x.0), i128::from(c.y.0 - b.y.0)),
        );
        // A line that runs out and straight back to its start is left as it is.
        if u.0 * v.1 - u.1 * v.0 == 0 && !(a == c && points.len() == 3) {
            points.remove(i);
            // Back to its own corner: the stretch there and back goes.
            if points[i - 1] == points[i] {
                points.remove(i);
            }
            i = (i - 1).max(1);
        } else {
            i += 1;
        }
    }
    points
}

/// Whether the route's `path` and every `pushed` line keep the Track Tool's rules on the
/// board with the pushed lines in their new places and the route's `placed` copper. Each
/// segment's check comes out of `budget`.
fn keeps_rules(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    placed: &[(Uuid, Option<Uuid>, Shape)],
    path: &[Point],
    pushed: &[Pushed],
    budget: &mut Budget,
) -> Result<bool, OutOfSteps> {
    let tally = Tally::default();
    let moved = Moved::of(pushed);
    let ignore: Vec<Uuid> = r.ignore.iter().chain(&moved.hidden).copied().collect();
    let head = (r.layer, r.width, r.net);
    for w in path.windows(2) {
        let clear = check(copper, pcb, head, &ignore, w[0], w[1], &tally)
            .without_nets(&r.partners)
            .is_empty()
            && moved.hits(pcb, head, w[0], w[1], &tally).is_empty();
        tally.pay(budget)?;
        if !clear {
            return Ok(false);
        }
    }
    let route: Vec<(Uuid, Option<Uuid>, Shape)> = path
        .windows(2)
        .map(|w| (r.layer, r.net, segment(w[0], w[1], r.width)))
        .chain(placed.iter().cloned())
        .collect();
    for (i, line) in pushed.iter().enumerate() {
        if line.via.is_some() {
            let clear = via_clear(copper, pcb, &route, &r.ignore, pushed, i, &tally);
            tally.pay(budget)?;
            if !clear {
                return Ok(false);
            }
            continue;
        }
        let track = (line.layer, line.width, line.net);
        let bad = gains_micro_segment(pcb, line, &tally)
            || gains_bad_end(copper, pushed, i, &[], &tally)
            || super::smoothing::gains_sharp_join(
                pcb,
                line,
                &super::smoothing::before(pcb, r, line),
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
            let clear = check_geometry(copper, pcb, track, &moved.hidden, g, &tally).is_empty()
                && others.shape_hits(pcb, track, &shape, &tally).is_empty()
                && !too_close(pcb, track, shape, &route, &tally);
            tally.pay(budget)?;
            if !clear {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Whether a segment from `a` to `b` of line `which` of `pushed` keeps the Track Tool's
/// rules: against the board with every pushed line in its new place, the other pushed
/// lines, and the route's own copper `route`. Each check's work goes in `tally`.
pub(super) fn line_clear<'a>(
    copper: &'a Copper,
    pcb: &'a PcbDocument,
    route: &'a [(Uuid, Option<Uuid>, Shape)],
    also_hidden: &[Uuid],
    pushed: &[Pushed],
    which: usize,
    tally: &'a Tally,
) -> impl Fn(Point, Point) -> bool + 'a {
    let line = &pushed[which];
    let hidden: Vec<Uuid> = (pushed.iter().flat_map(|p| p.objects()))
        .chain(also_hidden.iter().copied())
        .collect();
    let others = Moved::of(
        &pushed
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != which)
            .map(|(_, p)| p.clone())
            .collect::<Vec<_>>(),
    );
    let track = (line.layer, line.width, line.net);
    move |a: Point, b: Point| {
        check(copper, pcb, track, &hidden, a, b, tally).is_empty()
            && others.hits(pcb, track, a, b, tally).is_empty()
            && !too_close(pcb, track, segment(a, b, track.1), route, tally)
    }
}

/// Whether the moved Via `which` of `pushed` keeps the rules a placed Via does, against the
/// board with every pushed neighbour in its new place, the route's own copper `route`, and
/// other holes at `hole_to_hole` (but one its old place was as near to). The board objects
/// `also_hidden` are left out. Its work goes in `tally`.
pub(super) fn via_clear(
    copper: &Copper,
    pcb: &PcbDocument,
    route: &[(Uuid, Option<Uuid>, Shape)],
    also_hidden: &[Uuid],
    pushed: &[Pushed],
    which: usize,
    tally: &Tally,
) -> bool {
    let moved = &pushed[which];
    let Some(via) = &moved.via else { return true };
    let Some(board) = pcb.via(via.uuid) else {
        return false;
    };
    let hidden: Vec<Uuid> = (pushed.iter().flat_map(Pushed::objects))
        .chain(also_hidden.iter().copied())
        .collect();
    let at = moved.points[0];
    let omitted = (via.lands.iter())
        .filter(|(_, land)| land.is_none())
        .map(|(layer, _)| *layer)
        .collect();
    let proposal = Proposal::Via {
        span: board.span,
        omitted,
        at,
        diameter: board.diameter,
        hole: via.hole,
        net: moved.net,
    };
    tally.tests(super::tally::CHECK_STEPS);
    let (hits, work) = copper.clearance_and_work(pcb, &proposal, &hidden);
    tally.note(work);
    if !hits.is_empty()
        || !crate::keepout::keepouts_hit(pcb, &proposal).is_empty()
        || !super::edges_hit(pcb, &proposal).is_empty()
    {
        return false;
    }
    let others: Vec<Pushed> = (pushed.iter().enumerate())
        .filter(|(i, _)| *i != which)
        .map(|(_, p)| p.clone())
        .collect();
    if !Moved::of(&others).via_hits(pcb, &proposal).is_empty() {
        return false;
    }
    let bore = Shape::disc(at, via.hole);
    tally.boxes((route.len() * via.lands.len()) as u64);
    for &(layer, land) in &via.lands {
        let field = RuleField::HoleVia;
        for (_, net, other) in route.iter().filter(|(l, ..)| *l == layer) {
            if moved.net.is_some() && *net == moved.net {
                continue;
            }
            tally.tests(1);
            let hole = (&bore, moved.net, field);
            let gap = bore.distance(other);
            if crate::copper::bore_breach_between(pcb, hole, (other, *net), layer, gap).is_some() {
                return false;
            }
        }
        let Some(land) = land else { continue };
        let track = (layer, land, moved.net);
        if too_close(pcb, track, Shape::disc(at, land), route, tally) {
            return false;
        }
    }
    holes_clear(copper, pcb, &hidden, &others, moved, via, tally)
}

/// Whether the hole of `moved` keeps `hole_to_hole` from every other plated hole, but those
/// its board place was already as near to.
fn holes_clear(
    copper: &Copper,
    pcb: &PcbDocument,
    hidden: &[Uuid],
    others: &[Pushed],
    moved: &Pushed,
    via: &super::PushedVia,
    tally: &Tally,
) -> bool {
    let reach = crate::rules::largest(pcb, RuleKind::HoleToHole, RuleField::Min);
    let (now, was) = (moved.points[0], moved.board[0]);
    let hole = |at: Point| Shape::disc(at, via.hole);
    let near = {
        let r = reach.0 + via.hole.0;
        rstar::AABB::from_corners([now.x.0 - r, now.y.0 - r], [now.x.0 + r, now.y.0 + r])
    };
    let keeps = |net: Option<Uuid>, other: &Shape| {
        tally.tests(1);
        let Some(gap) = crate::rules::hole_to_hole_between(pcb, moved.net, net) else {
            return true;
        };
        let (new, old) = (hole(now).distance(other), hole(was).distance(other));
        new >= gap.0 as f64 || new >= old
    };
    via.lands.iter().all(|(layer, _)| {
        (copper.bores_in(*layer, near).into_iter())
            .filter(|(item, ..)| !hidden.contains(&item.object()))
            .all(|(_, net, _, other)| keeps(net, other))
    }) && others.iter().all(|other| {
        let Some(v) = &other.via else { return true };
        // Vias of one stack go together.
        other.points[0] == now
            || !v
                .lands
                .iter()
                .any(|(l, _)| via.lands.iter().any(|(m, _)| l == m))
            || keeps(other.net, &Shape::disc(other.points[0], v.hole))
    })
}

/// Whether pushed `line` has a segment no longer than its Net's `micro_segment` length that
/// its Tracks did not already have: a push that only just reaches a line jogs it by a few
/// nanometres, which DRC would flag, so such a push is refused.
pub(super) fn gains_micro_segment(pcb: &PcbDocument, line: &Pushed, tally: &Tally) -> bool {
    let Some(limit) = resolve(pcb, line.net, RuleKind::MicroSegment, RuleField::MaxLength) else {
        return false;
    };
    let max = limit.value.length().expect("a length").0 as f64;
    let board = super::smoothing::board_points(pcb, line).unwrap_or_default();
    let had: Vec<(Point, Point)> = (super::bends::pieces(&board, &line.board_bends).iter())
        .map(TrackGeometry::ends)
        .collect();
    line.pieces().iter().any(|g| {
        let (a, b) = g.ends();
        let length = super::bends::length(g);
        tally.boxes(1);
        length <= max && {
            tally.boxes(had.len() as u64);
            !had.iter()
                .any(|&(p, q)| (p, q) == (a, b) || (q, p) == (a, b))
        }
    })
}

/// [`line_clear`] for a piece of any geometry, an arc's included, of line `which`.
pub(super) fn geometry_clear<'a>(
    copper: &'a Copper,
    pcb: &'a PcbDocument,
    pushed: &[Pushed],
    which: usize,
    also_hidden: &[Uuid],
    tally: &'a Tally,
) -> impl Fn(&TrackGeometry) -> bool + 'a {
    let line = &pushed[which];
    let hidden: Vec<Uuid> = (pushed.iter().flat_map(|p| p.objects()))
        .chain(also_hidden.iter().copied())
        .collect();
    let others = Moved::of(
        &pushed
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != which)
            .map(|(_, p)| p.clone())
            .collect::<Vec<_>>(),
    );
    let track = (line.layer, line.width, line.net);
    move |geometry: &TrackGeometry| {
        check_geometry(copper, pcb, track, &hidden, geometry, tally).is_empty()
            && others
                .shape_hits(pcb, track, &Shape::track(geometry, track.1), tally)
                .is_empty()
    }
}

/// Whether pushed `line` has an end that DRC flags where its Tracks' end was fine: a
/// poor connection (a push can leave a line's first or last segment shorter than its
/// width beside the next, whose copper the end's cap then touches), or a dangling end
/// (an end whose cap touched copper, such as the line's own body where it hooks back,
/// that has moved away). Such a push is refused. The line is `which` of `pushed`; the
/// board objects `also_hidden` are left out. An end on a joint that moved is on the other
/// copper that moved with it.
pub(super) fn gains_bad_end(
    copper: &Copper,
    pushed: &[Pushed],
    which: usize,
    also_hidden: &[Uuid],
    tally: &Tally,
) -> bool {
    let line = &pushed[which];
    let n = line.points.len();
    if n < 2 || line.via.is_some() {
        return false;
    }
    let pieces = line.pieces();
    let k = pieces.len();
    if k == 0 {
        return false;
    }
    // Each end is tested against the line's own segments and the board, up to four times.
    tally.tests(4 * n as u64);
    let hidden: Vec<Uuid> = (pushed.iter().flat_map(Pushed::objects))
        .chain(also_hidden.iter().copied())
        .collect();
    let board =
        |end: usize| (line.board.len() > 1).then(|| line.board[end * (line.board.len() - 1)]);
    // The other pushed copper of its Net that a joint of it, or a cut Track, brings there.
    let brought: Vec<(Point, Shape)> = if line.joints.is_empty() && line.cut.is_empty() {
        Vec::new()
    } else {
        (pushed.iter().enumerate())
            .filter(|(i, p)| *i != which && p.net == line.net)
            .flat_map(|(_, p)| p.copper())
            .filter(|(layer, _)| *layer == line.layer)
            .flat_map(|(_, shape)| {
                [line.points[0], line.points[n - 1]]
                    .into_iter()
                    .filter(|&end| shape.contains(end))
                    .map(|end| (end, shape.clone()))
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    tally.boxes(pushed.len() as u64);
    let ends = [
        (line.points[0], 1..k, line.tracks.first(), board(0)),
        (line.points[n - 1], 0..k - 1, line.tracks.last(), board(1)),
    ];
    ends.into_iter().any(|(end, rest, track, board)| {
        // Joined at its very end to copper that came along: as good as it was.
        if brought.iter().any(|(at, _)| *at == end) {
            return false;
        }
        // Its Track's end where the board has it, to compare with.
        let was = board.unwrap_or(end);
        let track: Vec<Uuid> = track.or(line.cut.first()).copied().into_iter().collect();
        let own: Vec<Shape> = (pieces[rest].iter())
            .map(|g| Shape::track(g, line.width))
            .collect();
        let at = (line.layer, line.net);
        let poor = |hidden: &[Uuid], own: &[Shape], end: Point| {
            super::clipped::poor_end(copper, at, hidden, own, end, line.width)
        };
        let alone = |hidden: &[Uuid], own: &[Shape], end: Point| {
            alone_end(copper, line.layer, hidden, own, end, line.width)
        };
        (poor(&hidden, &own, end) && !poor(&track, &[], was))
            || (alone(&hidden, &own, end) && !alone(&track, &[], was))
    })
}

/// Whether a Track end's round cap at `end` touches no copper but its own Track: none of
/// `own` and no board item but the `hidden` Tracks. This is DRC's `dangling` test.
fn alone_end(
    copper: &Copper,
    layer: Uuid,
    hidden: &[Uuid],
    own: &[Shape],
    end: Point,
    width: Nm,
) -> bool {
    let cap = Shape::disc(end, width);
    !own.iter().any(|s| s.touches(&cap))
        && (copper.items_touching(layer, &cap).into_iter()).all(
            |i| matches!(i, Item::Track { uuid } | Item::Via { uuid } if hidden.contains(&uuid)),
        )
}

pub(super) fn segment(from: Point, to: Point, width: Nm) -> Shape {
    Shape::track(&TrackGeometry::Line { from, to }, width)
}

/// Whether `shape`, copper of a Track `(layer, _, net)`, comes closer to other-Net copper
/// in `others` than the clearance.
pub(super) fn too_close(
    pcb: &PcbDocument,
    (layer, _, net): (Uuid, Nm, Option<Uuid>),
    shape: Shape,
    others: &[(Uuid, Option<Uuid>, Shape)],
    tally: &Tally,
) -> bool {
    tally.boxes(others.len() as u64);
    others.iter().any(|(l, n, other)| {
        *l == layer && !(net.is_some() && *n == net) && {
            let (d, work) = shape.distance_and_work(other);
            tally.tests(1);
            tally.note(work);
            crate::copper::breach_between(pcb, (&shape, net), (other, *n), layer, d).is_some()
        }
    })
}

/// The pushed lines laid over the Copper index: their Tracks hidden from it, and their
/// new segments as copper of their Nets.
pub(super) struct Moved {
    /// The board Tracks the pushed lines replace.
    pub hidden: Vec<Uuid>,
    /// Each new segment, and each land of a moved Via: its Layer, Net, the line's first
    /// Track or the Via, and its copper.
    copper: Vec<(Uuid, Option<Uuid>, Item, Shape)>,
    /// The bore of each moved Via on each Layer.
    bores: Vec<(Uuid, Option<Uuid>, Item, Shape)>,
}

impl Moved {
    pub fn of(pushed: &[Pushed]) -> Moved {
        Moved {
            hidden: pushed.iter().flat_map(|p| p.objects()).collect(),
            copper: pushed
                .iter()
                .flat_map(|p| {
                    let item = p.item();
                    (p.copper().into_iter()).map(move |(layer, shape)| (layer, p.net, item, shape))
                })
                .collect(),
            bores: pushed
                .iter()
                .flat_map(|p| {
                    let via = p.via.iter();
                    via.flat_map(|v| v.lands.iter().map(move |(l, _)| (*l, v.hole)))
                        .map(|(l, hole)| (l, p.net, p.item(), Shape::disc(p.points[0], hole)))
                })
                .collect(),
        }
    }

    /// The pushed lines a proposed Via or Free Pad comes too close to, each by its first
    /// Track: its lands at the copper clearance, its bore at the hole clearance on every
    /// Layer.
    pub fn via_hits(&self, pcb: &PcbDocument, proposal: &Proposal) -> Vec<ClearanceHit> {
        if matches!(proposal, Proposal::Track { .. }) {
            return Vec::new();
        }
        let bore = proposal.bore();
        let (pieces, net) = proposal.pieces(pcb);
        let mut hits: Vec<ClearanceHit> = Vec::new();
        for (layer, land) in &pieces {
            for (l, n, first, other) in &self.copper {
                if l != layer || (net.is_some() && *n == net) {
                    continue;
                }
                // The land at the clearance for where it and the line face each other,
                // the bore at the hole clearance.
                let land = proposal.has_land(*layer).then(|| {
                    crate::copper::breach_between(
                        pcb,
                        (land, net),
                        (other, *n),
                        *layer,
                        land.distance(other),
                    )
                });
                let bore = bore.as_ref().and_then(|(bore, field)| {
                    let gap = bore.distance(other);
                    let hole = (bore, net, *field);
                    crate::copper::bore_breach_between(pcb, hole, (other, *n), *layer, gap)
                });
                for (gap, required) in land.flatten().into_iter().chain(bore) {
                    hits.push(ClearanceHit {
                        item: *first,
                        layer: *layer,
                        net: *n,
                        required,
                        actual: Nm(gap.max(0.0).floor() as i64),
                    });
                }
            }
            if proposal.has_land(*layer) {
                hits.extend(self.bore_hits(pcb, (*layer, net), land));
            }
        }
        hits.sort_by_key(|h| (h.item, h.layer, h.actual.0 - h.required.0));
        hits.dedup_by_key(|h| (h.item, h.layer));
        hits
    }

    /// The moved Vias whose bore `shape`, copper on `net`, comes too close to.
    fn bore_hits(
        &self,
        pcb: &PcbDocument,
        (layer, net): (Uuid, Option<Uuid>),
        shape: &Shape,
    ) -> Vec<ClearanceHit> {
        (self.bores.iter())
            .filter(|(l, n, ..)| *l == layer && !(net.is_some() && *n == net))
            .filter_map(|(_, n, item, bore)| {
                let hole = (bore, *n, RuleField::HoleVia);
                let gap = shape.distance(bore);
                let found = crate::copper::bore_breach_between(pcb, hole, (shape, net), layer, gap);
                found.map(|(gap, required)| ClearanceHit {
                    item: *item,
                    layer,
                    net: *n,
                    required,
                    actual: Nm(gap.max(0.0).floor() as i64),
                })
            })
            .collect()
    }

    /// The pushed lines a segment `from`–`to` of a Track `(layer, width, net)` comes too
    /// close to, each by its first Track, at the closest point. Its work goes in `tally`.
    pub fn hits(
        &self,
        pcb: &PcbDocument,
        (layer, width, net): (Uuid, Nm, Option<Uuid>),
        from: Point,
        to: Point,
        tally: &Tally,
    ) -> Vec<ClearanceHit> {
        self.shape_hits(pcb, (layer, width, net), &segment(from, to, width), tally)
    }

    /// [`Moved::hits`] for a Track's copper of any geometry, `shape`.
    pub fn shape_hits(
        &self,
        pcb: &PcbDocument,
        (layer, _, net): (Uuid, Nm, Option<Uuid>),
        shape: &Shape,
        tally: &Tally,
    ) -> Vec<ClearanceHit> {
        let mut hits: Vec<ClearanceHit> = Vec::new();
        tally.boxes(self.copper.len() as u64);
        for (l, n, first, other) in &self.copper {
            if *l != layer || (net.is_some() && *n == net) {
                continue;
            }
            let (gap, work) = shape.distance_and_work(other);
            tally.tests(1);
            tally.note(work);
            if let Some((gap, required)) =
                crate::copper::breach_between(pcb, (shape, net), (other, *n), layer, gap)
            {
                hits.push(ClearanceHit {
                    item: *first,
                    layer,
                    net: *n,
                    required,
                    actual: Nm(gap.max(0.0).floor() as i64),
                });
            }
        }
        if !self.bores.is_empty() {
            tally.tests(self.bores.len() as u64);
            hits.extend(self.bore_hits(pcb, (layer, net), shape));
        }
        hits.sort_by_key(|h| (h.item, h.actual));
        hits.dedup_by_key(|h| h.item);
        hits
    }
}

/// The Commands that write one pushed neighbour. A Via moves to its new place. A line has
/// its Tracks set to the new path's pieces in
/// order, except that where the count changes the last Track takes the last piece, so both
/// ends of the line keep their Tracks; further pieces added, and Tracks left over deleted.
pub(super) fn commit_line(line: &Pushed) -> Vec<Value> {
    if let Some(via) = &line.via {
        return vec![json!({"id": "pcb.via.set", "params": {
            "vias": [via.uuid], "at": point(line.points[0])}})];
    }
    if !(line.bends.is_empty() && line.board_bends.is_empty()) {
        return commit_rounded(line);
    }
    let pieces: Vec<(Point, Point)> = line.points.windows(2).map(|w| (w[0], w[1])).collect();
    let (n, k) = (line.tracks.len(), pieces.len());
    let keep_last = n >= 2 && k >= 2 && n != k;
    let head = if keep_last { n.min(k) - 1 } else { n.min(k) };
    let set = |track: Uuid, (from, to): (Point, Point)| {
        json!({"id": "pcb.track.set", "params": {
            "tracks": [track], "start": point(from), "end": point(to)}})
    };
    let mut out: Vec<Value> = (0..head).map(|t| set(line.tracks[t], pieces[t])).collect();
    if keep_last {
        out.push(set(line.tracks[n - 1], pieces[k - 1]));
    }
    let added = if keep_last { k - 1 } else { k };
    if added > head {
        let points: Vec<Value> = line.points[head..=added]
            .iter()
            .map(|p| point(*p))
            .collect();
        out.push(json!({"id": "pcb.track.add", "params": {
            "net": line.net, "layer": line.layer, "points": points, "width": line.width.0}}));
    }
    let left = if keep_last { n - 1 } else { n };
    if left > head {
        out.push(json!({"id": "pcb.track.delete", "params": {"tracks": line.tracks[head..left]}}));
    }
    out
}

/// [`commit_line`] for a line that has arcs, or had them. A Track whose piece is still in
/// its place stays as it is; the other pieces go to its other Tracks in order, a straight
/// to a straight and an arc to an arc, then to new Tracks; and Tracks left over go.
fn commit_rounded(line: &Pushed) -> Vec<Value> {
    let pieces = line.pieces();
    let is_arc = |g: &TrackGeometry| matches!(g, TrackGeometry::Arc { .. });
    let same = |a: &TrackGeometry, b: &TrackGeometry| *a == *b || *a == super::bends::reversed(b);
    let mut free: Vec<usize> = (0..line.tracks.len()).collect();
    let mut left: Vec<bool> = vec![true; pieces.len()];
    for (i, piece) in pieces.iter().enumerate() {
        if let Some(k) =
            (free.iter()).position(|&t| line.was.get(t).is_some_and(|w| same(w, piece)))
        {
            free.remove(k);
            left[i] = false;
        }
    }
    let mut out = Vec::new();
    for (i, piece) in pieces
        .iter()
        .enumerate()
        .filter(|(i, _)| left[*i])
        .collect::<Vec<_>>()
    {
        let Some(k) = (free.iter())
            .position(|&t| line.was.get(t).is_some_and(|w| is_arc(w) == is_arc(piece)))
        else {
            continue;
        };
        let (from, to) = piece.ends();
        let mut params = json!({
            "tracks": [line.tracks[free.remove(k)]], "start": point(from), "end": point(to)});
        if let TrackGeometry::Arc { sweep, .. } = piece {
            params["sweep"] = json!(sweep.0);
        }
        out.push(json!({"id": "pcb.track.set", "params": params}));
        left[i] = false;
    }
    let mut i = 0;
    while i < pieces.len() {
        if !left[i] {
            i += 1;
            continue;
        }
        let mut points = Vec::new();
        while i < pieces.len() && left[i] {
            let mut p = point(pieces[i].ends().0);
            if let TrackGeometry::Arc { sweep, .. } = pieces[i] {
                p["sweep"] = json!(sweep.0);
            }
            points.push(p);
            i += 1;
        }
        points.push(point(pieces[i - 1].ends().1));
        out.push(json!({"id": "pcb.track.add", "params": {
            "net": line.net, "layer": line.layer, "points": points, "width": line.width.0}}));
    }
    if !free.is_empty() {
        let gone: Vec<Uuid> = free.iter().map(|&t| line.tracks[t]).collect();
        out.push(json!({"id": "pcb.track.delete", "params": {"tracks": gone}}));
    }
    out
}
