//! Walk-around: a line goes round everything near it on the board, on the shorter side of
//! each obstacle, and nothing moves.
//!
//! The line is walked round the hulls of the items the board names near it. A walk that
//! strays outside the box the board was asked about asks again, and walks the line afresh
//! if anything new turns up. The result is then checked against every obstacle with the
//! exact clearance test, so hulls only ever guide.

use reda_geom::{Bounds, Nm, Point};

use crate::board::{Board, Item};
use crate::budget::{Budget, OutOfSteps};
use crate::collide::breaches_budgeted;
use crate::hull::{Directions, Hull, grow};
use crate::types::{ItemId, Line, Path, Piece};
use crate::walk::{Side, WalkFail, walk};

/// Why a walk-around gave no line that reaches the end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WalkError {
    /// No path reaches the line's end: it is shut in by obstacles, or the line starts too
    /// close to one. `partial` runs as far as the walk got, ending at the point of the
    /// obstacles nearest the end (`None` when the start itself is blocked); `blocker` is
    /// the item it stopped at.
    NoPath {
        partial: Option<Line>,
        blocker: Option<ItemId>,
    },
    /// The work budget ran out.
    OutOfSteps,
}

impl From<OutOfSteps> for WalkError {
    fn from(_: OutOfSteps) -> WalkError {
        WalkError::OutOfSteps
    }
}

/// An obstacle the board named, with the clearance the line needs from it.
struct Obstacle {
    item: Item,
    clearance: Nm,
}

/// The obstacles known so far and their hulls, each hull tagged with its obstacle.
struct Known {
    dirs: Directions,
    obstacles: Vec<Obstacle>,
    hulls: Vec<Hull>,
    owner: Vec<usize>,
}

impl Known {
    fn new(dirs: Directions) -> Known {
        Known {
            dirs,
            obstacles: Vec::new(),
            hulls: Vec::new(),
            owner: Vec::new(),
        }
    }

    /// Adds the items not yet known that are obstacles to `walker`; whether any were new.
    /// Each hull built is a step of `budget`.
    fn add(
        &mut self,
        board: &impl Board,
        walker: &Item,
        items: Vec<Item>,
        width: Nm,
        budget: &mut Budget,
    ) -> Result<bool, OutOfSteps> {
        let mut added = false;
        for item in items {
            let seen = self.obstacles.iter().any(|o| match (o.item.id, item.id) {
                (Some(a), Some(b)) => a == b,
                _ => o.item == item,
            });
            if seen || (item.id.is_some() && item.id == walker.id) {
                continue;
            }
            let Some(clearance) = board.clearance(walker, &item) else {
                continue;
            };
            let index = self.obstacles.len();
            let hulls = Hull::of_in(&item, grow(clearance, width), self.dirs);
            budget.spend(hulls.len() as u64)?;
            for hull in hulls {
                self.hulls.push(hull);
                self.owner.push(index);
            }
            self.obstacles.push(Obstacle { item, clearance });
            added = true;
        }
        Ok(added)
    }

    fn id_of_hull(&self, hull: usize) -> Option<ItemId> {
        self.obstacles[self.owner[hull]].item.id
    }
}

/// The box round a line's copper.
fn copper_box(points: &[Point], width: Nm) -> Bounds {
    let half = Nm(width.0.div_euclid(2) + width.0.rem_euclid(2));
    let b = Bounds::of_points(points.iter().copied()).expect("a line has points");
    Bounds {
        min: Point::new(b.min.x - half, b.min.y - half),
        max: Point::new(b.max.x + half, b.max.y + half),
    }
}

fn holds(outer: Bounds, inner: Bounds) -> bool {
    outer.min.x <= inner.min.x
        && outer.min.y <= inner.min.y
        && outer.max.x >= inner.max.x
        && outer.max.y >= inner.max.y
}

/// Walks `line` round everything on its Layer that the board says is an obstacle to it,
/// on the shorter side of each. Returns the walked line, which reaches the same end and
/// keeps every rule's clearance.
///
/// Arcs the walk does not touch are kept; a touched arc becomes straight pieces. Where it
/// walks round an obstacle the line runs horizontal, vertical or at 45°.
pub fn walk_around(
    board: &impl Board,
    line: &Line,
    budget: &mut Budget,
) -> Result<Line, WalkError> {
    walk_around_in(board, line, Directions::Octagonal, budget)
}

/// As [`walk_around`], where the line runs only in `dirs` round an obstacle: horizontal
/// and vertical for the 90° Corner mode.
pub fn walk_around_in(
    board: &impl Board,
    line: &Line,
    dirs: Directions,
    budget: &mut Budget,
) -> Result<Line, WalkError> {
    let walker = line.item();
    let (flat, owner) = line.path.flattened();
    let mut known = Known::new(dirs);
    let mut asked = copper_box(&flat, line.width);
    let near = board.near(line.layer, asked, budget)?;
    known.add(board, &walker, near, line.width, budget)?;
    let walked = loop {
        let w = match walk(&flat, &known.hulls, Side::Shorter, budget) {
            Ok(w) => w,
            Err(WalkFail::OutOfSteps) => return Err(WalkError::OutOfSteps),
            Err(WalkFail::StartInside(h)) => {
                return Err(WalkError::NoPath {
                    partial: None,
                    blocker: known.id_of_hull(h),
                });
            }
        };
        let reach = copper_box(&w.points, line.width);
        if holds(asked, reach) {
            break w;
        }
        asked = asked.union(reach);
        let near = board.near(line.layer, asked, budget)?;
        if !known.add(board, &walker, near, line.width, budget)? {
            break w;
        }
    };
    let path = match walked.touched {
        None => line.path.clone(),
        Some(_) if line.path.is_straight() => Path::through(&walked.points),
        Some((first, last)) => splice(line, &flat, &owner, (first, last), &known, budget)?,
    };
    let result = Line {
        path,
        ..line.clone()
    };
    if !walked.reached {
        return Err(WalkError::NoPath {
            partial: Some(result),
            blocker: walked.blocker.and_then(|h| known.id_of_hull(h)),
        });
    }
    let item = result.item();
    for o in &known.obstacles {
        if breaches_budgeted(&item, &o.item, o.clearance, budget)? {
            return Err(WalkError::NoPath {
                partial: None,
                blocker: o.item.id,
            });
        }
    }
    Ok(result)
}

/// The path with the pieces the walk touched replaced by the walked run: the pieces
/// before and after are kept as they were, arcs included. The run is walked again over
/// just the touched pieces, so it starts and ends exactly where they do.
fn splice(
    line: &Line,
    flat: &[Point],
    owner: &[usize],
    (first, last): (usize, usize),
    known: &Known,
    budget: &mut Budget,
) -> Result<Path, WalkError> {
    let (p0, p1) = (owner[first], owner[last]);
    let from = owner
        .iter()
        .position(|&o| o == p0)
        .expect("a piece has chords");
    let to = owner
        .iter()
        .rposition(|&o| o == p1)
        .expect("a piece has chords")
        + 1;
    let run = match walk(&flat[from..=to], &known.hulls, Side::Shorter, budget) {
        Ok(w) => w.points,
        Err(WalkFail::OutOfSteps) => return Err(WalkError::OutOfSteps),
        Err(WalkFail::StartInside(h)) => {
            return Err(WalkError::NoPath {
                partial: None,
                blocker: known.id_of_hull(h),
            });
        }
    };
    let mut pieces: Vec<Piece> = line.path.pieces[..p0].to_vec();
    pieces.extend(run[1..].iter().map(|&to| Piece::Line { to }));
    if run.last() == Some(&flat[to]) {
        pieces.extend_from_slice(&line.path.pieces[p1 + 1..]);
    }
    Ok(Path {
        start: line.path.start,
        pieces,
    })
}
