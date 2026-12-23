//! Shove: the head goes where it is asked to, and movable lines in its way move aside.
//!
//! Written from the prose notes of the push-and-shove research and the trial,
//! never from router source.
//!
//! - **A shove step** takes a line the current line presses on and walks the line's whole
//!   board shape afresh round the hulls of every line it must give way to: the head, and
//!   each line pushed before it in the chain. Its ends stay where they are; only its
//!   interior moves. If it then meets fixed copper it walks round that on the shorter
//!   side, which may loop it round a small Pad, and must still be clear of what pushed
//!   it. Against a wall the shorter side runs back into its pusher, so the chain ends.
//! - **Which side.** Each way round is tried, shortest first. A way that wraps the pushed
//!   line round the start of a head, or round an end of a line pushed before it, is the
//!   wrong side: the old and new shapes of the line would enclose that point.
//! - **Joints.** A Via, or a T-junction, that the board names as a [`Joint`](crate::Joint)
//!   makes way too, with every line that ends on it: it goes to the nearest place clear of
//!   what pushes it ([`joint`]), and each of its lines is worked afresh from its board
//!   shape with that end moved. It moves when its own copper is pressed on, or when a line
//!   cannot make way because its end there is; otherwise it stays.
//! - **Order.** Depth first: a pushed line is checked next, so the chain is followed to
//!   its end before anything else moves. Each line has a rank: the head's is the highest,
//!   a pushed line's is one below its pusher's. A line never pushes one that outranks it,
//!   and a pushed line walks round every line that outranks it.
//! - **Failure.** A line that cannot be pushed (its end is pressed on, or fixed copper
//!   stops it) ends the chain, and the whole shove fails: there is no partial result.
//!   Pressure never runs back up the chain to bend the head.
//!
//! Every step is counted against the [`Budget`]; running out is an error like any other.
//! Lines are walked round hulls with edges in the shove's [`Directions`]: octagonal hulls
//! by default, so where they move they run horizontal, vertical or at 45°; at any angle a
//! line runs beside a slanted segment that pushes it. They keep every clearance by the
//! [`SLACK`](crate::SLACK).

use reda_geom::{Bounds, Nm, Point};

use crate::board::{Board, Item, ItemShape, Joint};
use crate::budget::{BOX_TESTS_PER_STEP, Budget, OutOfSteps};
use crate::collide::{breaches_budgeted, gap_budgeted, too_close};
use crate::hull::{Directions, Hull, SLACK, grow};
use crate::types::{End, Head, ItemId, JointId, Layer, Line, Path};
use crate::walk::{INSIDE, Side, Turn, WalkFail, reaches_into, walk};
use crate::walkaround::{WalkError, walk_around_in};

mod joint;

/// The lines and joints a shove moved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shoved {
    /// Each board line that moves, under its own id, in its new shape: the same ends
    /// (but where a joint moved one), and straight pieces where it moved. In the order they
    /// were first pushed.
    pub lines: Vec<Line>,
    /// Each joint that moves, and by how much.
    pub joints: Vec<(JointId, Point)>,
}

/// Why a shove gave no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShoveError {
    /// The chain of pushed lines ended at something that cannot move. `line` is the line
    /// that could not make way (`None` for a head line of new copper), `by` the fixed
    /// item that stopped it, when one did.
    Blocked {
        line: Option<ItemId>,
        by: Option<ItemId>,
    },
    /// The work budget ran out.
    OutOfSteps,
}

impl From<OutOfSteps> for ShoveError {
    fn from(_: OutOfSteps) -> ShoveError {
        ShoveError::OutOfSteps
    }
}

/// The rank of the head: above every pushed line.
const HEAD_RANK: u32 = u32::MAX;

/// A head item or a pushed line: copper that is not where the board has it.
struct Active {
    item: Item,
    kind: Kind,
    rank: u32,
    /// The points a line pushed by this one must not wrap round: a head line's start, a
    /// pushed line's ends.
    roots: Vec<Point>,
}

/// What an active item is.
enum Kind {
    Head,
    /// A pushed line: as the board has it, walked afresh each time it is pushed, and the
    /// moved joint (by its place in [`Shover::joints`]) each of its ends sits on.
    Line {
        original: Line,
        ends: [Option<usize>; 2],
    },
    /// Copper of a moved joint: the joint, and the item where the board has it.
    Joint {
        of: usize,
        original: Item,
    },
}

/// A joint the shove has moved.
struct Moving {
    id: JointId,
    joint: Joint,
    by: Point,
    rank: u32,
}

/// Why a line found no way: the fixed item that stopped it, when one did, and which of its
/// ends lie inside what pushes it.
struct NoWay {
    by: Option<ItemId>,
    pressed: [bool; 2],
}

/// What a line's copper comes too close to first.
enum Hit {
    /// A fixed item, a head, or a line that outranks it: the shove fails.
    Stop(Option<ItemId>),
    /// A line it may push: an active one, or one still where the board has it.
    Push(Option<usize>, Item),
}

struct Shover<'a, B> {
    board: &'a B,
    active: Vec<Active>,
    joints: Vec<Moving>,
    /// The shape each line had in the previous result, if the caller passed one.
    previous: &'a dyn Fn(ItemId) -> Option<Vec<Point>>,
    /// The directions of the hulls pushed lines are walked round.
    dirs: Directions,
}

/// Moves the movable lines that `head` comes too close to, and the lines those come too
/// close to in turn, until every line is clear. The head itself never moves.
///
/// A Track the board names is movable unless [`Board::is_fixed`] says otherwise; every
/// other item is fixed, but for the copper of a joint the board names. A movable Track is pushed as one line:
/// the [`Board`] should name a whole line, from joint to joint, as one item.
pub fn shove(board: &impl Board, head: &Head, budget: &mut Budget) -> Result<Shoved, ShoveError> {
    shove_in(board, head, Directions::Octagonal, budget)
}

/// [`shove`] with the pushed lines walked round hulls with edges in `dirs`
/// ([`Directions::Any`]: a line runs beside a slanted segment that pushes it).
pub fn shove_in(
    board: &impl Board,
    head: &Head,
    dirs: Directions,
    budget: &mut Budget,
) -> Result<Shoved, ShoveError> {
    shove_preferring_in(board, head, &|_| None, dirs, budget)
}

/// [`shove`] with a hint: `previous` gives the shape a line had in the previous result
/// (the caller's last answer, by the line's id). Where a pushed line can go round on either
/// side, the side it was on then is tried first, so a line does not flip from one side to
/// the other as the head moves a little. A line it gives nothing for is pushed as by
/// [`shove`]. The hint is an input like any other: the same inputs give the same result.
pub fn shove_preferring(
    board: &impl Board,
    head: &Head,
    previous: &dyn Fn(ItemId) -> Option<Vec<Point>>,
    budget: &mut Budget,
) -> Result<Shoved, ShoveError> {
    shove_preferring_in(board, head, previous, Directions::Octagonal, budget)
}

/// [`shove_preferring`] with the pushed lines walked round hulls with edges in `dirs`.
pub fn shove_preferring_in(
    board: &impl Board,
    head: &Head,
    previous: &dyn Fn(ItemId) -> Option<Vec<Point>>,
    dirs: Directions,
    budget: &mut Budget,
) -> Result<Shoved, ShoveError> {
    let mut s = Shover {
        board,
        active: Vec::new(),
        joints: Vec::new(),
        previous,
        dirs,
    };
    for line in &head.lines {
        s.active.push(Active {
            item: line.item(),
            kind: Kind::Head,
            rank: HEAD_RANK,
            roots: vec![line.path.start],
        });
    }
    for (via, _) in &head.vias {
        let (lo, hi) = (
            via.span.from.min(via.span.to),
            via.span.from.max(via.span.to),
        );
        for layer in lo.0..=hi.0 {
            s.active.push(Active {
                item: Item {
                    id: via.id,
                    net: via.net,
                    layer: Layer(layer),
                    shape: ItemShape::Via {
                        at: via.at,
                        diameter: via.diameter,
                    },
                },
                kind: Kind::Head,
                rank: HEAD_RANK,
                roots: Vec::new(),
            });
        }
    }
    let mut stack: Vec<usize> = (0..s.active.len()).rev().collect();
    while let Some(&current) = stack.last() {
        budget.spend(1)?;
        match s.first_hit(current, budget)? {
            None => {
                stack.pop();
            }
            Some(Hit::Stop(by)) => {
                return Err(ShoveError::Blocked {
                    line: s.active[current].item.id,
                    by,
                });
            }
            Some(Hit::Push(at, item)) => {
                let pushed = s.push(current, at, item, budget)?;
                stack.retain(|i| !pushed.contains(i));
                stack.extend(pushed);
            }
        }
    }
    let lines = s
        .active
        .iter()
        .filter(|a| matches!(a.kind, Kind::Line { .. }))
        .filter_map(|a| line_of(&a.item))
        .collect();
    let joints = (s.joints.iter())
        .filter(|j| j.by != Point::default())
        .map(|j| (j.id, j.by))
        .collect();
    Ok(Shoved { lines, joints })
}

/// The line an item is, when it is a Track.
fn line_of(item: &Item) -> Option<Line> {
    match &item.shape {
        ItemShape::Track { path, width } => Some(Line {
            id: item.id,
            net: item.net,
            layer: item.layer,
            width: *width,
            path: path.clone(),
        }),
        _ => None,
    }
}

/// The box round an item's copper, for asking the board what is near it.
fn copper_box(item: &Item) -> Bounds {
    let grown = |points: Vec<Point>, r: i64| {
        let b = Bounds::of_points(points).expect("an item has points");
        Bounds {
            min: Point::new(b.min.x - Nm(r), b.min.y - Nm(r)),
            max: Point::new(b.max.x + Nm(r), b.max.y + Nm(r)),
        }
    };
    match &item.shape {
        ItemShape::Track { path, width } => grown(path.flattened().0, (width.0 + 1) / 2),
        ItemShape::Via { at, diameter } => grown(vec![*at], (diameter.0 + 1) / 2),
        ItemShape::Pad(shape) => {
            let (lo, hi) = shape.bounds();
            grown(vec![Point::from(lo), Point::from(hi)], 0)
        }
        ItemShape::Zone { outline, .. } | ItemShape::Keepout { outline } => {
            grown(outline.clone(), 0)
        }
    }
}

impl<B: Board> Shover<'_, B> {
    /// Whether a board item can be pushed: an unfixed Track, or copper of a joint. Asking
    /// after a joint comes out of `budget`.
    fn movable(&self, item: &Item, budget: &mut Budget) -> Result<bool, OutOfSteps> {
        let Some(id) = item.id else {
            return Ok(false);
        };
        Ok(match item.shape {
            ItemShape::Track { .. } => !self.board.is_fixed(id),
            _ => self.board.joint_of(id, budget)?.is_some(),
        })
    }

    /// Whether the board item is shown by an active item instead, or goes with a moved
    /// joint.
    fn replaced(&self, item: &Item) -> bool {
        item.id.is_some_and(|id| {
            self.active.iter().any(|a| a.item.id == Some(id))
                || self.joints.iter().any(|j| j.joint.with.contains(&id))
        })
    }

    /// Everything on `layer` that copper inside `area` might come too close to: the board's
    /// items, with the active items in place of the ones they replace. An active item is
    /// tagged with its index.
    fn near(
        &self,
        layer: Layer,
        area: Bounds,
        budget: &mut Budget,
    ) -> Result<Vec<(Option<usize>, Item)>, OutOfSteps> {
        let board = self.board.near(layer, area, budget)?;
        // The active items are read too, in place of the board's.
        let active = self.active.iter().filter(|a| a.item.layer == layer);
        budget.spend(active.map(|a| a.item.read_steps()).sum())?;
        let mut items: Vec<(Option<usize>, Item)> = self
            .active
            .iter()
            .enumerate()
            .filter(|(_, a)| a.item.layer == layer)
            .map(|(i, a)| (Some(i), a.item.clone()))
            .collect();
        items.extend(
            board
                .into_iter()
                .filter(|i| !self.replaced(i))
                .map(|i| (None, i)),
        );
        Ok(items)
    }

    /// The first item the active item `current` comes too close to, by the exact test.
    /// Anything that stops the shove is reported before a line to push. Of the lines it
    /// may push, the one it comes nearest is pushed first (the first the board names, of
    /// two as near), so the order does not hang on how the board lists them and a
    /// mirrored or turned board pushes in the same order.
    fn first_hit(&self, current: usize, budget: &mut Budget) -> Result<Option<Hit>, OutOfSteps> {
        let cur = &self.active[current];
        let mut push: Option<(f64, Hit)> = None;
        for (at, other) in self.near(cur.item.layer, copper_box(&cur.item), budget)? {
            if at == Some(current) {
                continue;
            }
            let Some(clearance) = self.board.clearance(&cur.item, &other) else {
                continue;
            };
            let gap = gap_budgeted(&cur.item, &other, budget)?;
            if !too_close(gap, clearance) {
                continue;
            }
            let gives_way = match at {
                Some(i) => {
                    !matches!(self.active[i].kind, Kind::Head) && self.active[i].rank <= cur.rank
                }
                None => self.movable(&other, budget)?,
            };
            if !gives_way {
                return Ok(Some(Hit::Stop(other.id)));
            }
            if push.as_ref().is_none_or(|(nearest, _)| gap < *nearest) {
                push = Some((gap, Hit::Push(at, other)));
            }
        }
        Ok(push.map(|(_, hit)| hit))
    }

    /// Pushes `item` (active at `at`, or still on the board) clear of `current` and of
    /// everything that outranks it: a line is walked round it, with a joint one of its ends
    /// is on where that end is pressed; copper of a joint takes the joint with it. Returns
    /// what moved, by index among the active items.
    fn push(
        &mut self,
        current: usize,
        at: Option<usize>,
        item: Item,
        budget: &mut Budget,
    ) -> Result<Vec<usize>, ShoveError> {
        let pusher = self.active[current].rank;
        let index = match at {
            Some(i) => i,
            None => match line_of(&item) {
                Some(line) => self.activate_line(line, budget)?,
                None => {
                    let id = item.id.expect("a pushed item is the board's");
                    let joint = (self.board.joint_of(id, budget)?).expect("copper of a joint");
                    return self.move_joint(joint, pusher, item.id, budget);
                }
            },
        };
        if let Kind::Joint { of, .. } = self.active[index].kind {
            return self.move_joint(self.joints[of].id, pusher, item.id, budget);
        }
        let rank = pusher.saturating_sub(1);
        match self.walked(index, rank, budget)? {
            Ok(line) => {
                self.set_line(index, line, rank);
                Ok(vec![index])
            }
            Err(no) => {
                for (k, end) in [End::Start, End::End].into_iter().enumerate() {
                    if no.pressed[k]
                        && let Some(id) = item.id
                        && let Some(joint) = self.board.joint_at(id, end, budget)?
                    {
                        return self.move_joint(joint, pusher, item.id, budget);
                    }
                }
                Err(ShoveError::Blocked {
                    line: item.id,
                    by: no.by,
                })
            }
        }
    }

    /// The active line `line` is, made active where it is not yet.
    fn activate_line(&mut self, line: Line, budget: &mut Budget) -> Result<usize, OutOfSteps> {
        budget.spend_boxes(self.active.len() as u64)?;
        if let Some(i) = self.active.iter().position(|a| a.item.id == line.id) {
            return Ok(i);
        }
        let mut line = line;
        if let Some(corners) = line.id.and_then(|id| self.board.corners_of(id)) {
            line.path = Path::through(&corners);
        }
        self.active.push(Active {
            roots: vec![line.path.start, line.path.end()],
            item: line.item(),
            kind: Kind::Line {
                original: line,
                ends: [None, None],
            },
            rank: 0,
        });
        Ok(self.active.len() - 1)
    }

    /// Puts active line `index` where `line` has it, at `rank`.
    fn set_line(&mut self, index: usize, line: Line, rank: u32) {
        let a = &mut self.active[index];
        a.roots = vec![line.path.start, line.path.end()];
        a.item = line.item();
        a.rank = rank;
    }

    /// The board shape of active line `index`, its ends where their joints are now, walked
    /// round every item that outranks `rank`, and then round any fixed copper it meets.
    fn walked(
        &self,
        index: usize,
        rank: u32,
        budget: &mut Budget,
    ) -> Result<Result<Line, NoWay>, OutOfSteps> {
        let Kind::Line { original, ends } = &self.active[index].kind else {
            unreachable!("only a line is walked");
        };
        let original = original.clone();
        let walker = original.item();
        let (old, _) = original.path.flattened();
        let by = ends.map(|j| j.map_or(Point::default(), |j| self.joints[j].by));
        let flat = joint::reshaped(&old, by, self.dirs);
        let mut pushers: Vec<(Item, Nm)> = Vec::new();
        let mut roots: Vec<Point> = Vec::new();
        let mut hulls: Vec<Hull> = Vec::new();
        for (i, a) in self.active.iter().enumerate() {
            if i == index || a.rank <= rank || a.item.layer != original.layer {
                continue;
            }
            let Some(clearance) = self.board.clearance(&walker, &a.item) else {
                continue;
            };
            let grown = grow(clearance, original.width);
            let mut built = Hull::of_in(&a.item, grown, self.dirs);
            budget.spend(built.len() as u64)?;
            // Where the line's board shape lies inside a hull only within the slack, its
            // copper there is at the clearance or further (a line laid at exactly the
            // clearance, such as a stack's next line, whose fixed end can't move): that
            // hull is taken without the slack, so the line stays where it is instead of
            // starting inside the hull or taking a jog of a few nanometres.
            let mut tight: Option<Vec<Hull>> = None;
            for (k, hull) in built.iter_mut().enumerate() {
                // Its box tests paid in whole steps, so the fraction of a step the
                // budget carries is the same as without this test.
                budget.spend((2 * flat.len() as u64).div_ceil(BOX_TESTS_PER_STEP))?;
                let shallow = reaches_into(&flat, hull, INSIDE)
                    && !reaches_into(&flat, hull, SLACK.0 as f64 + INSIDE);
                if shallow {
                    let tight =
                        tight.get_or_insert_with(|| Hull::of_in(&a.item, grown - SLACK, self.dirs));
                    *hull = tight[k].clone();
                }
            }
            hulls.extend(built);
            pushers.push((a.item.clone(), clearance));
            roots.extend(&a.roots);
        }
        let mut ways: Vec<Vec<Point>> = Vec::new();
        for side in [Side::Turn(Turn::Ccw), Side::Turn(Turn::Cw), Side::Shorter] {
            match walk(&flat, &hulls, side, budget) {
                Ok(w) if w.reached && !ways.contains(&w.points) => ways.push(w.points),
                Ok(_) | Err(WalkFail::StartInside(_)) => {}
                Err(WalkFail::OutOfSteps) => return Err(OutOfSteps),
            }
        }
        ways.sort_by(|a, b| length(a).total_cmp(&length(b)));
        // The side the line was on last time first, shortest first on each side.
        let before = original.id.and_then(|id| (self.previous)(id));
        if let Some(was) = before.and_then(|shape| side(&flat, &shape)) {
            ways.sort_by_key(|way| side(&flat, way) != Some(was));
        }
        let mut by = None;
        for way in ways {
            let line = Line {
                path: Path::through(&way),
                ..original.clone()
            };
            match self.clear_of_fixed(line, &old, &pushers, &roots, budget)? {
                Ok(line) => return Ok(Ok(line)),
                Err(b) => by = by.or(b),
            }
        }
        let pressed =
            [flat[0], flat[flat.len() - 1]].map(|end| hulls.iter().any(|h| h.holds(end, INSIDE)));
        budget.spend_boxes(2 * hulls.len() as u64)?;
        Ok(Err(NoWay { by, pressed }))
    }

    /// The pushed `line` walked round the fixed copper it comes too close to, on the
    /// shorter side, if it is then still clear of its `pushers` and on the right side of
    /// their `roots`. Otherwise the fixed item that stopped it, if one did.
    fn clear_of_fixed(
        &self,
        line: Line,
        old: &[Point],
        pushers: &[(Item, Nm)],
        roots: &[Point],
        budget: &mut Budget,
    ) -> Result<Result<Line, Option<ItemId>>, OutOfSteps> {
        let fixed = Fixed { shover: self };
        let item = line.item();
        let near = fixed.near(line.layer, copper_box(&item), budget)?;
        let mut met = None;
        for other in near {
            let Some(c) = self.board.clearance(&item, &other) else {
                continue;
            };
            if breaches_budgeted(&item, &other, c, budget)? {
                met = Some(other.id);
                break;
            }
        }
        let line = match met {
            None => line,
            Some(by) => match walk_around_in(&fixed, &line, self.dirs, budget) {
                Ok(walked) => walked,
                Err(WalkError::OutOfSteps) => return Err(OutOfSteps),
                Err(WalkError::NoPath { blocker, .. }) => return Ok(Err(blocker.or(by))),
            },
        };
        let met = met.flatten();
        let item = line.item();
        let (new, _) = line.path.flattened();
        for root in roots {
            // A crossing test with each edge of the outline the two shapes close.
            budget.spend_boxes((old.len() + new.len()) as u64)?;
            if encloses(old, &new, *root) {
                return Ok(Err(met));
            }
        }
        for (pusher, clearance) in pushers {
            if breaches_budgeted(&item, pusher, *clearance, budget)? {
                return Ok(Err(met));
            }
        }
        Ok(Ok(line))
    }
}

/// The board with only its fixed items, and none the shove has made active: what a
/// pushed line walks round.
struct Fixed<'s, 'a, B> {
    shover: &'s Shover<'a, B>,
}

impl<B: Board> Board for Fixed<'_, '_, B> {
    fn near(
        &self,
        layer: Layer,
        area: Bounds,
        budget: &mut Budget,
    ) -> Result<Vec<Item>, OutOfSteps> {
        let items = self.shover.board.near(layer, area, budget)?;
        let mut fixed = Vec::with_capacity(items.len());
        for i in items {
            if !self.shover.movable(&i, budget)? && !self.shover.replaced(&i) {
                fixed.push(i);
            }
        }
        Ok(fixed)
    }

    fn is_fixed(&self, _: ItemId) -> bool {
        true
    }

    fn clearance(&self, a: &Item, b: &Item) -> Option<Nm> {
        self.shover.board.clearance(a, b)
    }
}

fn length(points: &[Point]) -> f64 {
    points
        .windows(2)
        .map(|w| ((w[1].x.0 - w[0].x.0) as f64).hypot((w[1].y.0 - w[0].y.0) as f64))
        .sum()
}

/// Which side of its `old` shape a line's `new` shape bulges to: the sign of the area the
/// two enclose between them, `None` where they enclose none.
fn side(old: &[Point], new: &[Point]) -> Option<bool> {
    let ring: Vec<Point> = old.iter().chain(new.iter().rev()).copied().collect();
    let twice: f64 = (0..ring.len())
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            a.x.0 as f64 * b.y.0 as f64 - b.x.0 as f64 * a.y.0 as f64
        })
        .sum();
    // Less than a square micrometre is no side at all.
    (twice.abs() > 2e6).then_some(twice > 0.0)
}

/// Whether `q` lies inside the outline a line's `old` and `new` shapes close between
/// them (even-odd): the line has been pushed round `q`.
fn encloses(old: &[Point], new: &[Point], q: Point) -> bool {
    let ring: Vec<Point> = old.iter().chain(new.iter().rev()).copied().collect();
    let (x, y) = (q.x.0 as f64, q.y.0 as f64);
    let mut inside = false;
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        let (ax, ay, bx, by) = (a.x.0 as f64, a.y.0 as f64, b.x.0 as f64, b.y.0 as f64);
        if (ay > y) != (by > y) && x < ax + (y - ay) / (by - ay) * (bx - ax) {
            inside = !inside;
        }
    }
    inside
}
