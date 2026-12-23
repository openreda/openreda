//! The `walkaround` obstacle mode: the corner path is walked round other-Net copper by
//! `reda-router`, on the shorter side of each obstacle, and nothing moves.
//!
//! The router walks round hulls whose edges follow the Corner mode: octagons at 45°,
//! rectangles at 90°, and for Any Angle octagons turned to run with each slanted Track
//! segment ([`directions`]). Where an octagon turns the route by more than 45°
//! (where it meets a hull's side, or leaves it), [`corners_45`] cuts the corner with a 45°
//! segment, so a 45° route only ever turns by 45°.

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, Uuid};
use reda_router::{Budget, Directions, Line, Path, WalkError, walk_around_in};
use schemars::JsonSchema;
use serde::Serialize;

use super::board::{Laid, RouteBoard};
use super::path::CornerMode;
use crate::copper::Copper;

/// Why the chosen obstacle mode gave way to the next in the fallback chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FallbackReason {
    /// The work budget ran out ("too complex").
    Budget,
    /// No way round was found.
    Blocked,
}

/// The corner path `path` on `layer`, walked round everything in its way: the new corners,
/// from the same start to the same end. The result has not yet been checked against the
/// board's rules. The work comes out of `budget`.
#[allow(clippy::too_many_arguments, reason = "one walk's whole setting")]
pub(super) fn walk(
    copper: &Copper,
    pcb: &PcbDocument,
    (layer, width, net): (Uuid, Nm, Option<Uuid>),
    corner: CornerMode,
    ignore: &[Uuid],
    overlay: Laid<'_>,
    path: &[Point],
    budget: &mut Budget,
) -> Result<Vec<Point>, FallbackReason> {
    let board = RouteBoard::with(copper, pcb, ignore, overlay);
    let layer = board.layer(layer).ok_or(FallbackReason::Blocked)?;
    let line = Line {
        id: None,
        net: board.net(net),
        layer,
        width,
        path: Path::through(path),
    };
    match walk_around_in(&board, &line, directions(corner), budget) {
        Ok(walked) => Ok(walked.path.flattened().0),
        Err(WalkError::OutOfSteps) => Err(FallbackReason::Budget),
        Err(WalkError::NoPath { .. }) => Err(FallbackReason::Blocked),
    }
}

/// The directions of the hulls a route in `corner` mode walks round: rectangles at 90°,
/// octagons at 45°, and at any angle octagons turned to run with each slanted Track
/// segment, so the route runs beside it.
pub(super) fn directions(corner: CornerMode) -> Directions {
    match corner {
        CornerMode::Deg90 | CornerMode::Deg90Arc => Directions::Orthogonal,
        CornerMode::Deg45 | CornerMode::Deg45Arc => Directions::Octagonal,
        CornerMode::Any => Directions::Any,
    }
}

/// The directions of the hulls lines pushed by a route in `corner` mode are walked round:
/// octagons, so a pushed line's new stretches run horizontal, vertical or at 45°, but at
/// any angle a pushed line runs beside each slanted segment that pushes it.
pub(super) fn push_directions(corner: CornerMode) -> Directions {
    match corner {
        CornerMode::Any => Directions::Any,
        _ => Directions::Octagonal,
    }
}

/// How far, in nanometres, a walked segment may stray from an exact direction: a crossing
/// on a 45° hull edge can fall on a half nanometre.
const STRAY: i64 = 2;

/// The eight directions as whole steps, counter-clockwise from +x.
pub(in crate::route) const STEPS: [(i64, i64); 8] = [
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
    (0, -1),
    (1, -1),
];

/// The direction of `a`–`b` among [`STEPS`], within [`STRAY`], and its length in steps;
/// `None` for any other angle.
pub(in crate::route) fn direction(a: Point, b: Point) -> Option<(usize, i64)> {
    let (dx, dy) = (b.x.0 - a.x.0, b.y.0 - a.y.0);
    let steps = dx.abs().max(dy.abs());
    if steps <= STRAY {
        return None;
    }
    let sx = if dx.abs() <= STRAY { 0 } else { dx.signum() };
    let sy = if dy.abs() <= STRAY { 0 } else { dy.signum() };
    if sx != 0 && sy != 0 && (dx.abs() - dy.abs()).abs() > STRAY {
        return None;
    }
    STEPS
        .iter()
        .position(|&s| s == (sx, sy))
        .map(|d| (d, steps))
}

fn cross(a: (i64, i64), b: (i64, i64)) -> i64 {
    a.0 * b.1 - a.1 * b.0
}

fn step(p: Point, d: usize, n: i64) -> Point {
    let (sx, sy) = STEPS[d];
    Point::new(Nm(p.x.0 + sx * n), Nm(p.y.0 + sy * n))
}

/// The route with every turn of more than 45° cut by a 45° segment, as long as the cut
/// keeps the rules (`clear` says whether a segment does). A cut takes as much of the two
/// segments as it can, so a cut that meets a 45° hull edge runs on along it; a turn of
/// 135° is cut twice. Turns at other angles, and cuts that would break a rule, are left.
pub(super) fn corners_45(
    mut points: Vec<Point>,
    clear: &impl Fn(Point, Point) -> bool,
) -> Vec<Point> {
    let mut i = 1;
    let mut rounds = 0;
    while i + 1 < points.len() && rounds < 16 * points.len() {
        rounds += 1;
        let (q, p, n) = (points[i - 1], points[i], points[i + 1]);
        let (Some((d1, len_in)), Some((d2, len_out))) = (direction(q, p), direction(p, n)) else {
            i += 1;
            continue;
        };
        let turn = (d2 + 8 - d1) % 8;
        let turn = if turn > 4 {
            turn as i64 - 8
        } else {
            turn as i64
        };
        if turn.abs() < 2 || turn.abs() == 4 {
            i += 1;
            continue;
        }
        // The cut runs one step of 45° on from the incoming direction, from `a` back
        // along the incoming segment to `b` on along the outgoing one.
        let e = (d1 as i64 + turn.signum()).rem_euclid(8) as usize;
        let back = cross(STEPS[d2], STEPS[e]).abs();
        let on = cross(STEPS[d1], STEPS[e]).abs();
        let mut scale = (len_in / back).min(len_out / on);
        let mut cut = None;
        while scale > STRAY {
            let (a, b) = (step(p, d1, -back * scale), step(p, d2, on * scale));
            if clear(a, b) {
                cut = Some((a, b));
                break;
            }
            scale /= 2;
        }
        let Some((a, b)) = cut else {
            i += 1;
            continue;
        };
        points.splice(i..=i, [a, b]);
        tidy(&mut points, clear);
        i = 1;
    }
    points
}

/// Drops repeated points and corners that do not turn (within [`STRAY`]), where the
/// straightened segment keeps the rules.
fn tidy(points: &mut Vec<Point>, clear: &impl Fn(Point, Point) -> bool) {
    points.dedup();
    let mut i = 1;
    while i + 1 < points.len() {
        let (a, b, c) = (points[i - 1], points[i], points[i + 1]);
        let straight = match (direction(a, b), direction(b, c)) {
            (Some((d1, _)), Some((d2, _))) => d1 == d2,
            _ => {
                let turn = i128::from(b.x.0 - a.x.0) * i128::from(c.y.0 - b.y.0)
                    - i128::from(b.y.0 - a.y.0) * i128::from(c.x.0 - b.x.0);
                turn == 0
            }
        };
        if straight && clear(a, c) {
            points.remove(i);
        } else {
            i += 1;
        }
    }
}
