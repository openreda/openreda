//! Footprints pushing Footprints:
//! `push` in `pcb.place.obstacle_mode` and the Commands' `obstacle_mode`.
//!
//! - **What is pushed:** other unlocked Footprints whose Courtyard (or fallback box) on a
//!   side they share comes closer than `courtyard_clearance` to a moved one, as the DRC
//!   courtyard check compares them. Nothing else moves.
//! - **How one moves:** it slides the shortest distance that restores the clearance, by
//!   the convex hulls of the two Courtyards (exact for the usual convex Courtyard, never
//!   short for any), and does not rotate. A pushed Footprint pushes in turn, so a chain
//!   forms; one pushed into a moved Footprint slides away from it.
//! - **From scratch:** a [`Field`] holds the Footprints as they stand where the move
//!   starts; each [`Field::push`] works from there, so backing away lets them return.
//! - **Limits:** a pushed Footprint stays inside the Board Outline (unless it already
//!   crossed it where the move started), a locked Footprint never moves, and the work
//!   has a budget of steps ([`BUDGET`]). Any of the three ends the push with a [`Fallback`]:
//!   the move then acts as in `avoid`.
//! - **Pairs already too close where the move starts** never push each other, as they
//!   never stop an `avoid` move.

use std::collections::{BTreeMap, VecDeque};

use reda_model::geom::{Nm, Point};
use reda_model::{FootprintInstance, PcbDocument, Side, Uuid};
use reda_router::Budget;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ObstacleMode;
use crate::drc::placement::{areas_too_close, courtyard_clearance, courtyards_or_box};
use crate::zone::poly::{self, Area};

/// A Footprint's Courtyards (or fallback box) by side.
type Yards = BTreeMap<Side, Area>;

/// A box: (min, max) corners in nm.
type Box2 = ([i64; 2], [i64; 2]);

/// How much further than the exact clearance a push slides, in nm, so rounding to whole
/// nanometres never leaves the pair a hair too close.
const MARGIN: f64 = 2.0;

/// The steps one push may take: a quarter of the router's line budget. A step here (one
/// edge against one edge, or eight box tests) costs more than a router step: a whole
/// line budget of them took 66 ms in a release build, and this budget about 16 ms, inside
/// the Footprint `push` row's 33 ms worst (`footprint_push_whole_budget_time`).
pub const BUDGET: u64 = reda_router::budget::STEPS_PER_LINE / 4;

/// One Footprint a push moved, and how far.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Pushed {
    pub footprint: Uuid,
    pub by: Point,
}

/// Why a push gave up and the move acted as in `avoid`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FallbackReason {
    /// A locked Footprint was in the way: it never moves.
    Locked,
    /// A pushed Footprint would have crossed the Board Outline.
    Outline,
    /// The work budget ran out.
    Budget,
}

/// A push that fell back to `avoid`: what a Command's result and the Placement Bar show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Fallback {
    /// Always `avoid`.
    pub to: ObstacleMode,
    pub reason: FallbackReason,
    /// The locked Footprint in the way, or the one that would have left the board.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footprint: Option<Uuid>,
}

impl Fallback {
    fn new(reason: FallbackReason, footprint: Option<Uuid>) -> Fallback {
        Fallback {
            to: ObstacleMode::Avoid,
            reason,
            footprint,
        }
    }
}

/// What one [`Field::push`] gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Push {
    /// The Footprints pushed, in the order they were first pushed.
    pub pushed: Vec<Pushed>,
    /// Set when the push gave up; `pushed` is then empty.
    pub fell_back: Option<Fallback>,
    /// The steps the push took, of its [`BUDGET`].
    pub steps: u64,
}

#[derive(Clone, Debug)]
struct Body {
    uuid: Uuid,
    yards: Yards,
    bounds: Box2,
    locked: bool,
}

impl Body {
    fn of(pcb: &PcbDocument, f: &FootprintInstance) -> Option<Body> {
        let yards = courtyards_or_box(pcb, f);
        let bounds = yards_bounds(&yards)?;
        Some(Body {
            uuid: f.uuid,
            yards,
            bounds,
            locked: f.locked,
        })
    }
}

/// The Footprints a move may push, as they stand where it starts: built once a move and
/// asked once a cursor move.
#[derive(Clone, Debug)]
pub struct Field {
    required: Nm,
    /// Every Footprint outside the moved selection that has a Courtyard or fallback box.
    standing: Vec<Body>,
    /// The moved Footprints where the move starts, by UUID.
    start: BTreeMap<Uuid, Body>,
    /// The area inside the Board Outline, when the board has one.
    inside: Option<Area>,
}

impl Field {
    /// The Footprints of `pcb` that a move of `selection` (the moved objects, by UUID)
    /// may push: every one not in it.
    pub fn new(pcb: &PcbDocument, selection: &[Uuid]) -> Field {
        let mut standing = Vec::new();
        let mut start = BTreeMap::new();
        for f in pcb.footprints() {
            let Some(body) = Body::of(pcb, f) else {
                continue;
            };
            if selection.contains(&f.uuid) {
                start.insert(f.uuid, body);
            } else {
                standing.push(body);
            }
        }
        let inside = pcb
            .outline()
            .filter(|o| o.vertices.len() >= 3)
            .map(|o| poly::polygon(poly::contour(&o.vertices)));
        Field {
            required: courtyard_clearance(pcb),
            standing,
            start,
            inside,
        }
    }

    /// The pushes that clear the way for `moved`: the moved Footprints where the move puts
    /// them (`pcb` holds their Footprint copies). Worked from the positions the Field was
    /// built from.
    pub fn push(&self, pcb: &PcbDocument, moved: &[FootprintInstance]) -> Push {
        let movers: Vec<Body> = moved.iter().filter_map(|f| Body::of(pcb, f)).collect();
        let mut work = Work {
            field: self,
            movers: &movers,
            offsets: BTreeMap::new(),
            current: BTreeMap::new(),
            order: Vec::new(),
            queue: VecDeque::new(),
            queued: Vec::new(),
            at_start: BTreeMap::new(),
            outside_at_start: BTreeMap::new(),
            budget: Budget::new(BUDGET),
        };
        let out = work.run();
        let steps = work.budget.used();
        match out {
            Ok(()) => Push {
                pushed: (work.order.iter())
                    .map(|&s| Pushed {
                        footprint: self.standing[s].uuid,
                        by: work.offsets[&s],
                    })
                    .filter(|p| p.by != Point::default())
                    .collect(),
                fell_back: None,
                steps,
            },
            Err(fell_back) => Push {
                pushed: Vec::new(),
                fell_back: Some(fell_back),
                steps,
            },
        }
    }
}

/// Who is pushing next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pusher {
    Mover(usize),
    Standing(usize),
}

/// One push in progress.
struct Work<'a> {
    field: &'a Field,
    movers: &'a [Body],
    /// How far each pushed Footprint (by index in `field.standing`) has moved.
    offsets: BTreeMap<usize, Point>,
    /// Their Courtyards where they now are.
    current: BTreeMap<usize, (Yards, Box2)>,
    /// The order they were first pushed in.
    order: Vec<usize>,
    queue: VecDeque<Pusher>,
    queued: Vec<usize>,
    /// Pairs found too close where the move starts (standing index pairs, and
    /// `(usize::MAX - mover, standing)` for a moved one).
    at_start: BTreeMap<(usize, usize), bool>,
    outside_at_start: BTreeMap<usize, bool>,
    budget: Budget,
}

impl Work<'_> {
    fn run(&mut self) -> Result<(), Fallback> {
        for m in 0..self.movers.len() {
            self.queue.push_back(Pusher::Mover(m));
        }
        while let Some(pusher) = self.queue.pop_front() {
            match pusher {
                Pusher::Mover(m) => self.mover_pushes(m)?,
                Pusher::Standing(s) => {
                    self.queued.retain(|q| *q != s);
                    self.standing_pushes(s)?;
                }
            }
        }
        Ok(())
    }

    fn spend(&mut self, steps: u64) -> Result<(), Fallback> {
        self.budget
            .spend(steps)
            .map_err(|_| Fallback::new(FallbackReason::Budget, None))
    }

    fn spend_box(&mut self) -> Result<(), Fallback> {
        self.budget
            .spend_boxes(1)
            .map_err(|_| Fallback::new(FallbackReason::Budget, None))
    }

    /// Standing Footprint `s`'s Courtyards and box where it now is.
    fn yards_of(&self, s: usize) -> (&Yards, Box2) {
        match self.current.get(&s) {
            Some((yards, bounds)) => (yards, *bounds),
            None => (&self.field.standing[s].yards, self.field.standing[s].bounds),
        }
    }

    /// Whether two sets of Courtyards are too close, charging the box test and, past it,
    /// a step per pair of edges measured.
    fn close(&mut self, a: &Yards, ab: Box2, b: &Yards, bb: Box2) -> Result<bool, Fallback> {
        self.spend_box()?;
        if !poly::boxes_within(ab, bb, self.field.required.0) {
            return Ok(false);
        }
        self.spend(edges(a).max(1) * edges(b).max(1))?;
        Ok(too_close(a, b, self.field.required))
    }

    /// Whether moved Footprint `m` and standing `s` were too close where the move starts.
    fn mover_close_at_start(&mut self, m: usize, s: usize) -> Result<bool, Fallback> {
        let key = (usize::MAX - m, s);
        if let Some(close) = self.at_start.get(&key) {
            return Ok(*close);
        }
        let (field, movers) = (self.field, self.movers);
        let close = match field.start.get(&movers[m].uuid) {
            Some(start) => {
                let other = &field.standing[s];
                self.close(&start.yards, start.bounds, &other.yards, other.bounds)?
            }
            None => false,
        };
        self.at_start.insert(key, close);
        Ok(close)
    }

    fn standing_close_at_start(&mut self, s: usize, t: usize) -> Result<bool, Fallback> {
        let key = (s.min(t), s.max(t));
        if let Some(close) = self.at_start.get(&key) {
            return Ok(*close);
        }
        let field = self.field;
        let (a, b) = (&field.standing[s], &field.standing[t]);
        let close = self.close(&a.yards, a.bounds, &b.yards, b.bounds)?;
        self.at_start.insert(key, close);
        Ok(close)
    }

    /// Moved Footprint `m` pushes every standing one too close to it.
    fn mover_pushes(&mut self, m: usize) -> Result<(), Fallback> {
        let movers = self.movers;
        let mover = &movers[m];
        for s in 0..self.field.standing.len() {
            let (yards, bounds) = self.yards_of(s);
            let (yards, bounds) = (yards.clone(), bounds);
            if !self.close(&mover.yards, mover.bounds, &yards, bounds)? {
                continue;
            }
            if self.mover_close_at_start(m, s)? {
                continue;
            }
            self.slide(s, &mover.yards)?;
        }
        Ok(())
    }

    /// Pushed Footprint `s` first slides away from any moved Footprint it is too close to,
    /// then pushes every other standing one too close to it.
    fn standing_pushes(&mut self, s: usize) -> Result<(), Fallback> {
        let movers = self.movers;
        for (m, mover) in movers.iter().enumerate() {
            let (yards, bounds) = self.yards_of(s);
            let (yards, bounds) = (yards.clone(), bounds);
            if self.close(&mover.yards, mover.bounds, &yards, bounds)?
                && !self.mover_close_at_start(m, s)?
            {
                return self.slide(s, &mover.yards);
            }
        }
        let (own, own_bounds) = self.yards_of(s);
        let (own, own_bounds) = (own.clone(), own_bounds);
        for t in 0..self.field.standing.len() {
            if t == s {
                continue;
            }
            let (yards, bounds) = self.yards_of(t);
            let (yards, bounds) = (yards.clone(), bounds);
            if !self.close(&own, own_bounds, &yards, bounds)? {
                continue;
            }
            if self.standing_close_at_start(s, t)? {
                continue;
            }
            self.slide(t, &own)?;
        }
        Ok(())
    }

    /// Slides standing Footprint `s` the shortest way out of `from`'s clearance, and
    /// queues it to push in turn.
    fn slide(&mut self, s: usize, from: &Yards) -> Result<(), Fallback> {
        let field = self.field;
        let body = &field.standing[s];
        if body.locked {
            return Err(Fallback::new(FallbackReason::Locked, Some(body.uuid)));
        }
        let (yards, _) = self.yards_of(s);
        let yards = yards.clone();
        self.spend(edges(from) + edges(&yards))?;
        let by = escape(from, &yards, self.field.required);
        if by == Point::default() {
            return Ok(());
        }
        let offset = self.offsets.get(&s).copied().unwrap_or_default() + by;
        let moved = shifted(&body.yards, offset);
        let bounds = yards_bounds(&moved).expect("a body has a box");
        if self.leaves_board(s, &moved)? {
            return Err(Fallback::new(FallbackReason::Outline, Some(body.uuid)));
        }
        if !self.offsets.contains_key(&s) {
            self.order.push(s);
        }
        self.offsets.insert(s, offset);
        self.current.insert(s, (moved, bounds));
        if !self.queued.contains(&s) {
            self.queued.push(s);
            self.queue.push_back(Pusher::Standing(s));
        }
        Ok(())
    }

    /// Whether standing Footprint `s`, its Courtyards at `moved`, crosses the Board
    /// Outline when it didn't where the move started.
    fn leaves_board(&mut self, s: usize, moved: &Yards) -> Result<bool, Fallback> {
        let field = self.field;
        let Some(inside) = &field.inside else {
            return Ok(false);
        };
        let crosses = |yards: &Yards| {
            yards
                .values()
                .any(|area| !poly::difference(area, inside).is_empty())
        };
        let outline_edges = inside.iter().flatten().map(|c| c.len() as u64).sum::<u64>();
        if !self.outside_at_start.contains_key(&s) {
            self.spend(edges(&field.standing[s].yards) + outline_edges)?;
            let was = crosses(&field.standing[s].yards);
            self.outside_at_start.insert(s, was);
        }
        if self.outside_at_start[&s] {
            return Ok(false);
        }
        self.spend(edges(moved) + outline_edges)?;
        Ok(crosses(moved))
    }
}

/// Whether two Footprints' Courtyards on a side they share come closer than `required`.
fn too_close(a: &Yards, b: &Yards, required: Nm) -> bool {
    a.iter().any(|(side, area)| {
        b.get(side)
            .is_some_and(|other| areas_too_close(area, other, required))
    })
}

/// The edges of every contour.
fn edges(yards: &Yards) -> u64 {
    yards
        .values()
        .flatten()
        .flatten()
        .map(|c| c.len() as u64)
        .sum()
}

fn yards_bounds(yards: &Yards) -> Option<Box2> {
    yards
        .values()
        .filter_map(poly::bounds)
        .reduce(|(a, b), (c, d)| {
            (
                [a[0].min(c[0]), a[1].min(c[1])],
                [b[0].max(d[0]), b[1].max(d[1])],
            )
        })
}

fn shifted(yards: &Yards, by: Point) -> Yards {
    let (dx, dy) = (by.x.0, by.y.0);
    yards
        .iter()
        .map(|(side, area)| {
            let area = area
                .iter()
                .map(|shape| {
                    shape
                        .iter()
                        .map(|contour| {
                            contour
                                .iter()
                                .map(|p| poly::ip([p.x + dx, p.y + dy]))
                                .collect()
                        })
                        .collect()
                })
                .collect();
            (*side, area)
        })
        .collect()
}

/// The shortest slide of `body` that takes it `required` clear of `from` on every side
/// they share where they are too close: the longest of each side's.
fn escape(from: &Yards, body: &Yards, required: Nm) -> Point {
    let mut best = Point::default();
    let mut longest = 0.0;
    for (side, a) in from {
        let Some(b) = body.get(side) else {
            continue;
        };
        if !areas_too_close(a, b, required) {
            continue;
        }
        let by = escape_hulls(&hull(a), &hull(b), required.0 as f64);
        let length = (by.x.0 as f64).hypot(by.y.0 as f64);
        if length > longest {
            longest = length;
            best = by;
        }
    }
    best
}

/// The convex hull of an area's outer contours, counter-clockwise, without repeats.
fn hull(area: &Area) -> Vec<[i64; 2]> {
    let mut points: Vec<[i64; 2]> = area
        .iter()
        .filter_map(|shape| shape.first())
        .flatten()
        .map(|p| [p.x, p.y])
        .collect();
    points.sort_unstable();
    points.dedup();
    if points.len() < 3 {
        return points;
    }
    let cross = |o: [i64; 2], a: [i64; 2], b: [i64; 2]| {
        i128::from(a[0] - o[0]) * i128::from(b[1] - o[1])
            - i128::from(a[1] - o[1]) * i128::from(b[0] - o[0])
    };
    let mut lower: Vec<[i64; 2]> = Vec::new();
    for &p in &points {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<[i64; 2]> = Vec::new();
    for &p in points.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// The Minkowski sum of two convex counter-clockwise polygons.
fn minkowski(p: &[[i64; 2]], q: &[[i64; 2]]) -> Vec<[i64; 2]> {
    let lowest = |poly: &[[i64; 2]]| {
        (0..poly.len())
            .min_by_key(|&i| (poly[i][1], poly[i][0]))
            .unwrap_or(0)
    };
    let (n, m) = (p.len(), q.len());
    let (pi, qi) = (lowest(p), lowest(q));
    let at = |poly: &[[i64; 2]], start: usize, k: usize| poly[(start + k) % poly.len()];
    let mut out = Vec::with_capacity(n + m);
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        let (a, b) = (at(p, pi, i), at(q, qi, j));
        out.push([a[0] + b[0], a[1] + b[1]]);
        let (a1, b1) = (at(p, pi, i + 1), at(q, qi, j + 1));
        let ea = [a1[0] - a[0], a1[1] - a[1]];
        let eb = [b1[0] - b[0], b1[1] - b[1]];
        let cross = i128::from(ea[0]) * i128::from(eb[1]) - i128::from(ea[1]) * i128::from(eb[0]);
        // Take the edge that turns less; both when parallel. One polygon's edges done,
        // the other's follow.
        let (step_p, step_q) = match (i < n, j < m) {
            (true, true) => (cross >= 0, cross <= 0),
            (p, q) => (p, q),
        };
        i += usize::from(step_p);
        j += usize::from(step_q);
    }
    out
}

/// The shortest translation of the convex polygon `b` that takes it `c` clear of the
/// convex polygon `a`, rounded away from zero to whole nanometres.
fn escape_hulls(a: &[[i64; 2]], b: &[[i64; 2]], c: f64) -> Point {
    if a.len() < 3 || b.len() < 3 {
        return Point::default();
    }
    // `b` moved by `d` is within `c` of `a` while `d` is within `c` of `a ⊕ -b`.
    let negated: Vec<[i64; 2]> = b.iter().map(|p| [-p[0], -p[1]]).collect();
    let d = minkowski(a, &negated);
    let n = d.len();
    let mut inside = true;
    let mut depth = f64::INFINITY;
    let mut normal = [0.0, 0.0];
    let mut nearest = f64::INFINITY;
    let mut nearest_point = [0.0, 0.0];
    for k in 0..n {
        let (p, q) = (d[k], d[(k + 1) % n]);
        let (px, py) = (p[0] as f64, p[1] as f64);
        let (ex, ey) = ((q[0] - p[0]) as f64, (q[1] - p[1]) as f64);
        let length = ex.hypot(ey);
        if length == 0.0 {
            continue;
        }
        // Outward for a counter-clockwise polygon.
        let (nx, ny) = (ey / length, -ex / length);
        let outside = -(nx * px + ny * py);
        if outside > 0.0 {
            inside = false;
        }
        if -outside < depth {
            depth = -outside;
            normal = [nx, ny];
        }
        // The point of this edge nearest the origin.
        let t = (-(px * ex + py * ey) / (length * length)).clamp(0.0, 1.0);
        let (cx, cy) = (px + t * ex, py + t * ey);
        let distance = cx.hypot(cy);
        if distance < nearest {
            nearest = distance;
            nearest_point = [cx, cy];
        }
    }
    let (x, y) = if inside {
        let reach = depth + c + MARGIN;
        (normal[0] * reach, normal[1] * reach)
    } else {
        if nearest >= c {
            return Point::default();
        }
        let reach = c - nearest + MARGIN;
        (
            -nearest_point[0] / nearest * reach,
            -nearest_point[1] / nearest * reach,
        )
    };
    let away = |v: f64| Nm((v.abs().ceil() * v.signum()) as i64);
    Point::new(away(x), away(y))
}
