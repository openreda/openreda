//! What a split ([`super::split`]) and auto-shrink ([`super::shrink`]) share: a click's run
//! ended on its own line before what is in the way, the route going on from there as from
//! a Rule Area's edge ([`super::edges`]).

use super::super::stagger::Chain;
use super::edges::MAX_EDGES;
use super::*;

/// A line of the centreline as a frame: a point on it, the unit step along it and the one
/// to its left.
#[derive(Clone, Copy, Debug)]
pub(super) struct Frame {
    at: Point,
    pub(super) heading: (i64, i64),
    u: (f64, f64),
}

impl Frame {
    /// The frame at `at` along `heading`, which is not zero.
    pub(super) fn new(at: Point, heading: (i64, i64)) -> Frame {
        let (x, y) = (heading.0 as f64, heading.1 as f64);
        let len = x.hypot(y);
        Frame {
            at,
            heading,
            u: (x / len, y / len),
        }
    }

    /// The point `along` the line and `left` of it, to the nanometre.
    pub(super) fn point(&self, along: f64, left: f64) -> Point {
        let (u, v) = (self.u, (-self.u.1, self.u.0));
        Point::new(
            Nm(self.at.x.0 + (along * u.0 + left * v.0).round() as i64),
            Nm(self.at.y.0 + (along * u.1 + left * v.1).round() as i64),
        )
    }

    /// How far along the line and to its left `p` is.
    pub(super) fn of(&self, p: Point) -> (f64, f64) {
        let (x, y) = ((p.x.0 - self.at.x.0) as f64, (p.y.0 - self.at.y.0) as f64);
        (x * self.u.0 + y * self.u.1, y * self.u.0 - x * self.u.1)
    }
}

/// Where the pair goes on past the point its run ends at.
#[derive(Clone, Copy, Debug)]
pub(super) struct Onward {
    pub(super) width: Nm,
    pub(super) gap: Nm,
    /// Narrowed through a tight spot ([`PairRoute::shrunk`]).
    pub(super) shrunk: bool,
}

/// The click `r` would place toward `cursor` (or onto `targets`) ended on the line `on`:
/// its run to the frame's own point, arriving along it, then the end Lead-ins `leads`
/// makes from the two Tracks' ends there and the run's own frame at its end, past which the route goes on by `onward` with
/// its centreline on the same line. `n` counts the edges gone past, and each way tried
/// before this one, so a click's ways past several spots stay few. `None` where that run falls back, stops short or
/// arrives another way, a Lead-in breaks a rule, or nothing goes on past it.
pub(super) fn ended(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    s: &PairSettings,
    (cursor, targets, n): (Point, Option<[Point; 2]>, usize),
    (on, onward): (Frame, Onward),
    leads: impl FnOnce([Point; 2], &Frame) -> Option<[Vec<Point>; 2]>,
) -> Option<PairProposed> {
    if n >= MAX_EDGES {
        return None;
    }
    let plain = PairSettings {
        lookahead: false,
        auto_terminate: false,
        ..*s
    };
    let mut cut = super::propose::aimed(copper, pcb, r, on.at, None, &plain, false);
    if !cut.places() || !through(&cut) {
        return None;
    }
    let mut run = r.clone();
    place(&mut run, &cut);
    let [.., before, end] = run.centre[..] else {
        return None;
    };
    if end != on.at || !same_direction(delta(before, end), on.heading) {
        return None;
    }
    let tracks = run.tracks();
    let ends = [*tracks[0].last()?, *tracks[1].last()?];
    // Along the run as placed: on a line a rounding off its Corner mode's direction, the
    // two part by a few nanometres, and Lead-ins measured from the line end out of level.
    let paths = leads(ends, &Frame::new(end, delta(before, end)))?;
    let moved = Moved::of(&run.pushed);
    let clear = (0..2).all(|i| {
        path_hits((copper, pcb, &moved), &run, i, &paths[i]).is_empty()
            && apart(pcb, &run, &paths[i], &tracks[1 - i])
    });
    let back = paths.clone().map(|mut p| {
        p.reverse();
        p
    });
    if !clear || !apart(pcb, &run, &paths[0], &paths[1]) || over_own(&run, &back) {
        return None;
    }
    let last = [*paths[0].last()?, *paths[1].last()?];
    if !super::edges::keeps_values(pcb, &run, [&tracks[0], &tracks[1]])
        || !super::edges::keeps_values(pcb, &run, [&paths[0], &paths[1]])
    {
        return None;
    }
    for (track, path) in cut.tracks.iter_mut().zip(&paths) {
        track.place.extend(path.iter().skip(1));
    }
    cut.end_lead_ins = Some(paths);
    cut.ends_route = false;
    cut.removes = Removal::default();
    cut.note = None;
    cut.vias = Some(PairVias {
        chains: last.map(|t| Chain::stack(t, Vec::new())),
        layer: r.layer,
        width: onward.width,
        gap: onward.gap,
        stay: false,
        areas: r.areas.clone(),
        floor: r.floor,
        line: Some(on.at),
        shrunk: onward.shrunk,
    });
    let mut past = r.clone();
    place(&mut past, &cut);
    if !super::propose::aimed(copper, pcb, &past, cursor, targets, s, true).places() {
        return None;
    }
    let after = super::propose::within(copper, pcb, &past, (cursor, targets), s, n + 1);
    after.places().then(|| shown_on(cut, &after))
}

/// Whether `p` gets where it goes: it keeps every rule, falls back to nothing and stops
/// nowhere short.
pub(super) fn through(p: &PairProposed) -> bool {
    p.status == Status::Clear && p.blocked.is_empty() && p.fell_back.is_none()
}

/// `cut`, a click whose run ends at an edge, shown on to where the click goes past it
/// (`after`): each Track's run past the edge drawn as part of what the click places, and
/// how the rest went.
pub(super) fn shown_on(mut cut: PairProposed, after: &PairProposed) -> PairProposed {
    for (track, next) in cut.tracks.iter_mut().zip(&after.tracks) {
        let on = next.placed.iter().chain(&next.place);
        for &p in on {
            if track.place.last() != Some(&p) {
                track.place.push(p);
            }
        }
        track.look_ahead = next.look_ahead.clone();
    }
    cut.look_ahead = after.look_ahead.clone();
    cut.blocked = after.blocked.clone();
    cut.obstacles = after.obstacles.clone();
    cut.fell_back = cut.fell_back.or(after.fell_back);
    if after.status != Status::Clear {
        cut.status = after.status;
    }
    cut
}

/// The length of `path`.
pub(super) fn length(path: &[Point]) -> f64 {
    path.windows(2).map(|w| start::distance(w[0], w[1])).sum()
}
