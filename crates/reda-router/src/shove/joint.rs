//! Moving a joint out of the way: a Via, or a T-junction, with every line that ends on it.
//!
//! - **Where it goes.** The nearest place to where the board has it that is outside the hull
//!   of everything that outranks it and clear of fixed copper: on the edge of one such
//!   hull, or where two of them cross. The places are tried nearest first ([`Places`]).
//! - **Its lines.** Each is taken from its board shape with that end moved ([`reshaped`]):
//!   its last segment slides across so every angle stays, or where there is nothing to
//!   slide along, it runs on as it did and turns to the joint at the end. It is then walked
//!   as any pushed line is. Where a line finds no way, the next place is tried; where
//!   its other end is pressed too, that end's joint moves with this one.
//! - **What it can't do.** A line that outranks the pusher is never reshaped, so pressure
//!   does not run back up the chain.

use reda_geom::{Nm, Point};

use super::{Active, Fixed, Kind, Moving, ShoveError, Shover, copper_box};
use crate::board::{Board, Item, ItemShape};
use crate::budget::{Budget, OutOfSteps};
use crate::collide::breaches_budgeted;
use crate::hull::{Directions, Hull, grow};
use crate::smooth::Angles;
use crate::types::{End, ItemId, JointId};
use crate::walk::INSIDE;

/// How many places a push tries for its joints before it gives up.
const TRIES: usize = 12;

/// How many points [`Places`] looks at for one joint.
const LOOKS: usize = 96;

impl<B: Board> Shover<'_, B> {
    /// Moves the joint `id`, and each further joint the lines on it press, clear of
    /// everything that outranks `pusher` or is it. Returns every active item that moved, the
    /// joints' own copper last. `line` is what the failure is reported against.
    pub(super) fn move_joint(
        &mut self,
        id: JointId,
        pusher: u32,
        line: Option<ItemId>,
        budget: &mut Budget,
    ) -> Result<Vec<usize>, ShoveError> {
        let blocked = |by| ShoveError::Blocked { line, by };
        let rank = pusher.saturating_sub(1);
        let mut set: Vec<(usize, Places)> = Vec::new();
        let mut add = Some(id);
        let mut tries = 0;
        loop {
            if let Some(id) = add.take() {
                let j = self.activate_joint(id, budget)?.ok_or(blocked(None))?;
                if self.joints[j].rank > pusher {
                    return Err(blocked(None));
                }
                let mut places = Places::of(self, j, rank, budget)?;
                let Some(by) = places.next(self, j, budget)? else {
                    return Err(blocked(None));
                };
                self.joints[j].by = by;
                set.push((j, places));
            }
            // Every line on a joint of the set, from its board shape.
            let on_set = |ends: &[Option<usize>; 2]| {
                ends.iter()
                    .flatten()
                    .any(|j| set.iter().any(|(k, _)| k == j))
            };
            let lines: Vec<usize> = (self.active.iter().enumerate())
                .filter(|(_, a)| matches!(&a.kind, Kind::Line { ends, .. } if on_set(ends)))
                .map(|(i, _)| i)
                .collect();
            if lines.iter().any(|&i| self.active[i].rank > pusher) {
                return Err(blocked(None));
            }
            let mut walked = Vec::new();
            let mut failed = None;
            for &i in &lines {
                match self.walked(i, rank, budget)? {
                    Ok(line) => walked.push((i, line)),
                    Err(no) => {
                        failed = Some((i, no));
                        break;
                    }
                }
            }
            let Some((i, no)) = failed else {
                let mut moved: Vec<usize> = lines;
                for (i, line) in walked {
                    self.set_line(i, line, rank);
                }
                for &(j, _) in &set {
                    self.joints[j].rank = rank;
                    let by = self.joints[j].by;
                    for (i, a) in self.active.iter_mut().enumerate() {
                        if let Kind::Joint { of, original } = &a.kind
                            && *of == j
                        {
                            a.item = shifted(original, by);
                            a.rank = rank;
                            moved.push(i);
                        }
                    }
                }
                return Ok(moved);
            };
            // Its other end is pressed: that joint moves too, if it can.
            let Kind::Line { original, ends } = &self.active[i].kind else {
                unreachable!("a line was walked");
            };
            let (id, ends) = (original.id, *ends);
            for (k, end) in [End::Start, End::End].into_iter().enumerate() {
                let moving = ends[k].is_some_and(|j| set.iter().any(|(s, _)| *s == j));
                if no.pressed[k]
                    && !moving
                    && let Some(id) = id
                {
                    add = self.board.joint_at(id, end, budget)?;
                    if add.is_some() {
                        break;
                    }
                }
            }
            if add.is_some() {
                continue;
            }
            // Another place for the last joint of the set this line is on.
            tries += 1;
            if tries >= TRIES {
                return Err(blocked(no.by));
            }
            let (j, places) = (set.iter_mut().rev())
                .find(|(j, _)| ends.contains(&Some(*j)))
                .expect("the line is on a joint of the set");
            let Some(by) = places.next(self, *j, budget)? else {
                return Err(blocked(no.by));
            };
            self.joints[*j].by = by;
        }
    }

    /// The moved joint `id`, made active with its copper and its lines where it is not yet.
    fn activate_joint(
        &mut self,
        id: JointId,
        budget: &mut Budget,
    ) -> Result<Option<usize>, OutOfSteps> {
        if let Some(j) = self.joints.iter().position(|j| j.id == id) {
            return Ok(Some(j));
        }
        let Some(joint) = self.board.joint(id) else {
            return Ok(None);
        };
        let j = self.joints.len();
        for item in &joint.copper {
            budget.spend(item.read_steps())?;
            self.active.push(Active {
                item: item.clone(),
                kind: Kind::Joint {
                    of: j,
                    original: item.clone(),
                },
                rank: 0,
                roots: Vec::new(),
            });
        }
        for (line, end) in &joint.lines {
            let i = self.activate_line(line.clone(), budget)?;
            if let Kind::Line { ends, .. } = &mut self.active[i].kind {
                ends[usize::from(*end == End::End)] = Some(j);
            }
        }
        self.joints.push(Moving {
            id,
            joint,
            by: Point::default(),
            rank: 0,
        });
        Ok(Some(j))
    }
}

/// The places a joint may go, nearest to where the board has it first.
pub(super) struct Places {
    /// The discs that stand for the joint, about its centre: copper it carries, or the end
    /// of a line on it; each with its diameter.
    probes: Vec<(Item, Nm)>,
    /// The hulls of what outranks it, each grown for the probe that needs most.
    pushers: Vec<Hull>,
    /// Which pushers' hulls, and which fixed items, have given their edges.
    used: Vec<bool>,
    met: Vec<(Option<ItemId>, usize)>,
    /// The hulls whose edges are places.
    hulls: Vec<Hull>,
    queue: Vec<(f64, Point)>,
    looks: usize,
}

impl Places {
    fn of<B: Board>(
        s: &Shover<'_, B>,
        j: usize,
        rank: u32,
        budget: &mut Budget,
    ) -> Result<Places, OutOfSteps> {
        let joint = &s.joints[j].joint;
        let mut probes: Vec<(Item, Nm)> = (joint.copper.iter())
            .map(|item| (disc(item, joint.at), diameter(item, joint.at)))
            .collect();
        for (line, end) in &joint.lines {
            let at = match end {
                End::Start => line.path.start,
                End::End => line.path.end(),
            };
            // A line's end counts where the joint's copper on its Layer does not cover it.
            let reach = Nm(line.width.0 + 2 * distance(at, joint.at).ceil() as i64);
            if !(probes.iter())
                .any(|(p, d)| p.layer == line.layer && p.net == line.net && *d >= reach)
            {
                let mut item = line.item();
                item.shape = ItemShape::Track {
                    path: crate::types::Path::through(&[joint.at]),
                    width: reach,
                };
                probes.push((item, reach));
            }
        }
        let mut pushers = Vec::new();
        for (probe, d) in &probes {
            for a in &s.active {
                if a.rank <= rank || a.item.layer != probe.layer {
                    continue;
                }
                if let Some(c) = s.board.clearance(probe, &a.item) {
                    let hulls = Hull::of_in(&a.item, grow(c, *d), s.dirs);
                    budget.spend(hulls.len() as u64)?;
                    pushers.extend(hulls);
                }
            }
        }
        Ok(Places {
            probes,
            used: vec![false; pushers.len()],
            pushers,
            met: Vec::new(),
            hulls: Vec::new(),
            queue: vec![(0.0, joint.at)],
            looks: 0,
        })
    }

    /// The next place, as how far the joint moves from where the board has it.
    fn next<B: Board>(
        &mut self,
        s: &Shover<'_, B>,
        j: usize,
        budget: &mut Budget,
    ) -> Result<Option<Point>, OutOfSteps> {
        let (from, step) = (s.joints[j].joint.at, s.joints[j].joint.step);
        while self.looks < LOOKS {
            let Some(k) = (0..self.queue.len()).min_by(|&a, &b| {
                let key = |i: usize| (self.queue[i].0, self.queue[i].1.x.0, self.queue[i].1.y.0);
                key(a).partial_cmp(&key(b)).expect("finite distances")
            }) else {
                return Ok(None);
            };
            let (_, at) = self.queue.swap_remove(k);
            budget.spend_boxes(self.pushers.len() as u64)?;
            let inside: Vec<usize> = (0..self.pushers.len())
                .filter(|&i| self.pushers[i].holds(at, INSIDE))
                .collect();
            if !inside.is_empty() {
                for i in inside {
                    if !std::mem::replace(&mut self.used[i], true) {
                        self.add(self.pushers[i].clone(), from, step, budget)?;
                    }
                }
                continue;
            }
            self.looks += 1;
            if let Some(met) = self.meets_fixed(s, at - from, budget)? {
                for hull in met {
                    self.add(hull, from, step, budget)?;
                }
                continue;
            }
            return Ok(Some(at - from));
        }
        Ok(None)
    }

    /// Where the joint moved `by` comes too close to fixed copper: that item's hulls, none
    /// where they gave their edges before. `None` where it is clear.
    fn meets_fixed<B: Board>(
        &mut self,
        s: &Shover<'_, B>,
        by: Point,
        budget: &mut Budget,
    ) -> Result<Option<Vec<Hull>>, OutOfSteps> {
        let fixed = Fixed { shover: s };
        for (k, (probe, d)) in self.probes.iter().enumerate() {
            let item = shifted(probe, by);
            for other in fixed.near(item.layer, copper_box(&item), budget)? {
                let Some(c) = s.board.clearance(&item, &other) else {
                    continue;
                };
                if !breaches_budgeted(&item, &other, c, budget)? {
                    continue;
                }
                if self.met.contains(&(other.id, k)) {
                    return Ok(Some(Vec::new()));
                }
                self.met.push((other.id, k));
                let hulls = Hull::of_in(&other, grow(c, *d), s.dirs);
                budget.spend(hulls.len() as u64)?;
                return Ok(Some(hulls));
            }
        }
        Ok(None)
    }

    /// Takes the edges of `hull` as places: the nearest point of each to `from`, and where
    /// each crosses the edges of the hulls before it. A place nearer than `step` moves out
    /// to it.
    fn add(
        &mut self,
        hull: Hull,
        from: Point,
        step: Nm,
        budget: &mut Budget,
    ) -> Result<(), OutOfSteps> {
        let edges = |h: &Hull| -> Vec<(Point, Point)> {
            let p = h.points();
            (0..p.len()).map(|i| (p[i], p[(i + 1) % p.len()])).collect()
        };
        let mut found = Vec::new();
        for (a, b) in edges(&hull) {
            found.push(nearest(from, a, b));
        }
        for other in &self.hulls {
            budget.spend_boxes(1)?;
            let (x, y) = (hull.bounds(), other.bounds());
            if x.max.x < y.min.x || y.max.x < x.min.x || x.max.y < y.min.y || y.max.y < x.min.y {
                continue;
            }
            budget.spend_boxes((hull.points().len() * other.points().len()) as u64)?;
            for (a, b) in edges(&hull) {
                for (c, d) in edges(other) {
                    found.extend(crossing(a, b, c, d));
                }
            }
        }
        for mut p in found {
            let d = distance(p, from);
            if d > 0.0 && d < step.0 as f64 {
                let k = step.0 as f64 / d;
                p = Point::new(
                    Nm(from.x.0 + ((p.x.0 - from.x.0) as f64 * k).round() as i64),
                    Nm(from.y.0 + ((p.y.0 - from.y.0) as f64 * k).round() as i64),
                );
            }
            self.queue.push((distance(p, from), p));
        }
        self.hulls.push(hull);
        Ok(())
    }
}

fn distance(a: Point, b: Point) -> f64 {
    ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64)
}

/// The point of `a`-`b` nearest `p`, rounded to the nanometre.
fn nearest(p: Point, a: Point, b: Point) -> Point {
    let (dx, dy) = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
    let (px, py) = ((p.x.0 - a.x.0) as f64, (p.y.0 - a.y.0) as f64);
    let t = ((px * dx + py * dy) / (dx * dx + dy * dy).max(1.0)).clamp(0.0, 1.0);
    Point::new(
        Nm(a.x.0 + (t * dx).round() as i64),
        Nm(a.y.0 + (t * dy).round() as i64),
    )
}

/// Where `a`-`b` crosses `c`-`d`, rounded to the nanometre.
fn crossing(a: Point, b: Point, c: Point, d: Point) -> Option<Point> {
    let r = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
    let q = ((d.x.0 - c.x.0) as f64, (d.y.0 - c.y.0) as f64);
    let denom = r.0 * q.1 - r.1 * q.0;
    if denom == 0.0 {
        return None;
    }
    let ca = ((c.x.0 - a.x.0) as f64, (c.y.0 - a.y.0) as f64);
    let t = (ca.0 * q.1 - ca.1 * q.0) / denom;
    let u = (ca.0 * r.1 - ca.1 * r.0) / denom;
    ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)).then(|| {
        Point::new(
            Nm(a.x.0 + (t * r.0).round() as i64),
            Nm(a.y.0 + (t * r.1).round() as i64),
        )
    })
}

/// How wide the disc about `at` is that holds `item`'s copper.
fn diameter(item: &Item, at: Point) -> Nm {
    match &item.shape {
        ItemShape::Via { diameter, .. } => *diameter,
        _ => {
            let b = copper_box(item);
            let corners = [
                b.min,
                b.max,
                Point::new(b.min.x, b.max.y),
                Point::new(b.max.x, b.min.y),
            ];
            let centred =
                b.min.x.0 + b.max.x.0 == 2 * at.x.0 && b.min.y.0 + b.max.y.0 == 2 * at.y.0;
            if centred && b.max.x.0 - b.min.x.0 == b.max.y.0 - b.min.y.0 {
                // A bore: a disc about the joint's centre.
                Nm(b.max.x.0 - b.min.x.0)
            } else {
                let far = corners
                    .map(|c| distance(c, at))
                    .into_iter()
                    .fold(0.0, f64::max);
                Nm(2 * far.ceil() as i64)
            }
        }
    }
}

/// `item` as the disc about `at` that holds its copper.
fn disc(item: &Item, at: Point) -> Item {
    let mut out = item.clone();
    if !matches!(item.shape, ItemShape::Via { .. }) {
        out.shape = ItemShape::Pad(reda_geom::grown::Shape::disc(at, diameter(item, at)));
    }
    out
}

/// `item` moved by `by`.
fn shifted(item: &Item, by: Point) -> Item {
    let mut out = item.clone();
    match &mut out.shape {
        ItemShape::Via { at, .. } => *at = *at + by,
        ItemShape::Pad(shape) => *shape = shape.shifted(by),
        ItemShape::Track { path, .. } => {
            path.start = path.start + by;
            for piece in &mut path.pieces {
                use crate::types::Piece;
                match piece {
                    Piece::Line { to } | Piece::Arc { to, .. } => *to = *to + by,
                }
            }
        }
        // No joint has an area.
        ItemShape::Zone { .. } | ItemShape::Keepout { .. } => {}
    }
    out
}

/// The line through `points` with its start and end moved by `by`.
pub(super) fn reshaped(points: &[Point], by: [Point; 2], dirs: Directions) -> Vec<Point> {
    let none = Point::default();
    if by == [none, none] || points.len() < 2 {
        return points.to_vec();
    }
    let angles = match dirs {
        Directions::Any => Angles::Any,
        _ => Angles::Octagonal,
    };
    let n = points.len();
    if n == 2 {
        let (a, b) = (points[0] + by[0], points[1] + by[1]);
        if by[0] == by[1] {
            return vec![a, b];
        }
        // It leaves the end that stays as it did.
        if by[0] == none {
            return linked(a, b, points[0], points[1], angles);
        }
        let mut out = linked(b, a, points[1], points[0], angles);
        out.reverse();
        return out;
    }
    let mut out = points.to_vec();
    if by[1] != none {
        out = with_end(out, by[1], angles);
    }
    if by[0] != none {
        out.reverse();
        out = with_end(out, by[0], angles);
        out.reverse();
    }
    out
}

/// `points` (three or more) with the last moved by `by`: the last segment slides across,
/// along the segment before it, or where that has no room, the line turns to the new end.
fn with_end(mut points: Vec<Point>, by: Point, angles: Angles) -> Vec<Point> {
    let n = points.len();
    let (q, r, e) = (points[n - 3], points[n - 2], points[n - 1]);
    let to = e + by;
    let f = |a: Point, b: Point| ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
    let (u, v) = (f(q, r), f(r, e));
    let denom = u.0 * v.1 - u.1 * v.0;
    if denom != 0.0 {
        let w = f(q, to);
        // q + s·u = to − t·v
        let s = (w.0 * v.1 - w.1 * v.0) / denom;
        let t = (u.0 * w.1 - u.1 * w.0) / denom;
        if s > 0.0 && t > 0.0 {
            points[n - 2] = Point::new(
                Nm(q.x.0 + (s * u.0).round() as i64),
                Nm(q.y.0 + (s * u.1).round() as i64),
            );
            points[n - 1] = to;
            points.dedup();
            return points;
        }
    }
    points.truncate(n - 1);
    let link = linked(r, to, r, e, angles);
    points.extend(&link[1..]);
    points
}

/// The way from `a` to `b` that leaves `a` as the segment from `was` to `on` did, where one
/// does.
fn linked(a: Point, b: Point, was: Point, on: Point, angles: Angles) -> Vec<Point> {
    let d = ((on.x.0 - was.x.0) as f64, (on.y.0 - was.y.0) as f64);
    let ways = angles.links(a, b);
    let along = |way: &Vec<Point>| {
        way.first().is_some_and(|m| {
            let l = ((m.x.0 - a.x.0) as f64, (m.y.0 - a.y.0) as f64);
            (l.0 * d.1 - l.1 * d.0).abs() <= 2.0 * d.0.hypot(d.1) && l.0 * d.0 + l.1 * d.1 > 0.0
        })
    };
    let way = (ways.iter().find(|w| along(w)))
        .or(ways.first())
        .cloned()
        .unwrap_or_default();
    let mut out = vec![a];
    out.extend(way);
    out.push(b);
    out.dedup();
    out
}
