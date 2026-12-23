//! Walking a polyline round hulls: the one primitive walk-around, shove and dragging share.
//!
//! The part of the line inside the hulls is replaced by a run along the outside of their
//! union. Hulls that overlap are walked round as one; hulls apart are walked round one
//! after the other, each on its own side. The walk works on any convex hulls and has no
//! angle rule: the horizontal, vertical and 45° limit lives in [`crate::hull`].
//!
//! How it goes, from the research notes: find where the line first enters the
//! union, follow the union's outline from there in the chosen turn, switching to the next
//! hull wherever the outline runs into one, until the outline meets a point where the line
//! leaves the union for good; then follow the line again. An outline that comes back to
//! where it started without such a point means the end is shut in: a dead end.
//!
//! Points are worked in `f64` and rounded to the nanometre at the end. A point within
//! [`INSIDE`] of a hull's edge counts as on it, which the hull's [`SLACK`](crate::SLACK)
//! more than pays for.

use reda_geom::{Bounds, Nm, Point};

use crate::budget::{Budget, OutOfSteps};
use crate::hull::Hull;

/// How deep, in nanometres, a point may sit inside a hull and still count as on its edge:
/// more than the rounding of a walked corner to the nanometre.
pub const INSIDE: f64 = 2.0;

/// Which way round a hull: counter-clockwise or clockwise, with x right and y up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    Ccw,
    Cw,
}

/// Which side the line takes round each group of overlapping hulls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Always this way round.
    Turn(Turn),
    /// Whichever way is shorter, counter-clockwise on a tie.
    Shorter,
}

/// A walked line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Walk {
    /// The new corners: the line's start, then round every hull it entered.
    pub points: Vec<Point>,
    /// Whether it reaches the line's end. When not, the end is shut in (inside a hull, or
    /// in a space the hulls close off), and `points` stop at the point of the outline
    /// nearest to it.
    pub reached: bool,
    /// The first and last segment of the given line that the walk replaced, `None` when
    /// the line entered no hull.
    pub touched: Option<(usize, usize)>,
    /// When the end is shut in, the hull the walk stopped on.
    pub blocker: Option<usize>,
}

/// Why a walk could not start or finish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalkFail {
    /// The line starts inside a hull, so there is no outside to walk along.
    StartInside(usize),
    OutOfSteps,
}

impl From<OutOfSteps> for WalkFail {
    fn from(_: OutOfSteps) -> WalkFail {
        WalkFail::OutOfSteps
    }
}

type F = (f64, f64);

fn f(p: Point) -> F {
    (p.x.0 as f64, p.y.0 as f64)
}

fn sub(a: F, b: F) -> F {
    (a.0 - b.0, a.1 - b.1)
}

fn cross(a: F, b: F) -> f64 {
    a.0 * b.1 - a.1 * b.0
}

fn dot(a: F, b: F) -> f64 {
    a.0 * b.0 + a.1 * b.1
}

fn dist(a: F, b: F) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn lerp(a: F, b: F, t: f64) -> F {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

/// The part of segment `a`–`b` inside `hull` shrunk by `tol`, as parameters `t0 < t1`
/// along it, with the edge it enters through and the edge it leaves through (`None` where
/// the segment starts or ends inside).
fn clip(a: F, b: F, hull: &Hull, tol: f64) -> Option<(f64, f64, Option<usize>, Option<usize>)> {
    let v = hull.points();
    let n = v.len();
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    let (mut e0, mut e1) = (None, None);
    for j in 0..n {
        let (vj, vk) = (f(v[j]), f(v[(j + 1) % n]));
        let e = sub(vk, vj);
        let margin = tol * e.0.hypot(e.1);
        let fa = cross(e, sub(a, vj)) - margin;
        let fb = cross(e, sub(b, vj)) - margin;
        if fa <= 0.0 && fb <= 0.0 {
            return None;
        }
        if fa <= 0.0 {
            let t = fa / (fa - fb);
            if t > t0 || (e0.is_none() && t >= t0) {
                t0 = t;
                e0 = Some(j);
            }
        } else if fb < 0.0 {
            let t = fa / (fa - fb);
            if t < t1 {
                t1 = t;
                e1 = Some(j);
            }
        }
        if t0 >= t1 {
            return None;
        }
    }
    Some((t0, t1, e0, e1))
}

/// Whether the segment really enters the hull: deeper than [`INSIDE`].
fn enters(a: F, b: F, hull: &Hull) -> bool {
    clip(a, b, hull, INSIDE).is_some()
}

/// Whether the polyline `points` reaches deeper than `depth` nanometres into `hull`.
pub fn reaches_into(points: &[Point], hull: &Hull, depth: f64) -> bool {
    points.windows(2).any(|w| {
        let (a, b) = (f(w[0]), f(w[1]));
        boxes_meet(a, b, hull.bounds()) && clip(a, b, hull, depth).is_some()
    })
}

fn boxes_meet(a: F, b: F, bounds: Bounds) -> bool {
    a.0.min(b.0) <= bounds.max.x.0 as f64
        && a.0.max(b.0) >= bounds.min.x.0 as f64
        && a.1.min(b.1) <= bounds.max.y.0 as f64
        && a.1.max(b.1) >= bounds.min.y.0 as f64
}

/// The edge of `hull` nearest to `q`.
fn nearest_edge(hull: &Hull, q: F) -> usize {
    let v = hull.points();
    let n = v.len();
    (0..n)
        .map(|j| (j, nearest_on(f(v[j]), f(v[(j + 1) % n]), q).1))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(0, |(j, _)| j)
}

/// The parameter along `a`–`b` of the point nearest `q`, and how far that point is.
fn nearest_on(a: F, b: F, q: F) -> (f64, f64) {
    let e = sub(b, a);
    let len2 = dot(e, e);
    let t = if len2 == 0.0 {
        0.0
    } else {
        (dot(sub(q, a), e) / len2).clamp(0.0, 1.0)
    };
    (t, dist(lerp(a, b, t), q))
}

/// Where the line enters or leaves the union of hulls, by its parameter: the segment index
/// plus the fraction along it.
#[derive(Clone, Copy, Debug)]
struct Crossing {
    at: f64,
    point: F,
    hull: usize,
    edge: Option<usize>,
}

/// One stretch of the line inside the union.
#[derive(Clone, Copy, Debug)]
struct Inside {
    entry: Crossing,
    /// `None` when the line ends inside.
    exit: Option<Crossing>,
}

/// The stretches of the line inside the union of hulls, in order along it.
fn insides(line: &[F], hulls: &[Hull], budget: &mut Budget) -> Result<Vec<Inside>, OutOfSteps> {
    let mut spans: Vec<(Crossing, Option<Crossing>)> = Vec::new();
    for (i, w) in line.windows(2).enumerate() {
        let (a, b) = (w[0], w[1]);
        budget.spend_boxes(hulls.len() as u64)?;
        for (h, hull) in hulls.iter().enumerate() {
            if !boxes_meet(a, b, hull.bounds()) {
                continue;
            }
            budget.spend(1)?;
            if !enters(a, b, hull) {
                continue;
            }
            let Some((t0, t1, e0, e1)) = clip(a, b, hull, 0.0) else {
                continue;
            };
            let entry = Crossing {
                at: i as f64 + t0,
                point: lerp(a, b, t0),
                hull: h,
                edge: e0,
            };
            let exit = Crossing {
                at: i as f64 + t1,
                point: lerp(a, b, t1),
                hull: h,
                edge: e1,
            };
            let ends_inside = e1.is_none() && i + 2 == line.len();
            spans.push((entry, (!ends_inside).then_some(exit)));
        }
    }
    spans.sort_by(|a, b| a.0.at.total_cmp(&b.0.at));
    let mut merged: Vec<Inside> = Vec::new();
    for (entry, exit) in spans {
        if let Some(last) = merged.last_mut() {
            match last.exit {
                None => continue,
                Some(e) if entry.at <= e.at + 1e-9 => {
                    last.exit = match exit {
                        Some(x) if x.at > e.at => Some(x),
                        Some(_) => last.exit,
                        None => None,
                    };
                    continue;
                }
                _ => {}
            }
        }
        merged.push(Inside { entry, exit });
    }
    Ok(merged)
}

/// How a run along the outline ended.
enum Traced {
    /// It met the line leaving the union at `at`, the parameter of `point`.
    Left { points: Vec<F>, at: f64 },
    /// It came round to where it started: the end is shut in. `points` stop at the point
    /// of the outline nearest the line's end, which lies on hull `on`.
    ShutIn { points: Vec<F>, on: usize },
}

/// What a step along a hull edge runs into first.
#[derive(Clone, Copy)]
enum Event {
    /// The line leaving the union.
    Leave(Crossing),
    /// Another hull, entered through its `edge` at `at`.
    Switch { hull: usize, edge: usize, at: F },
}

/// Follows the outline of the union from `entry` in `turn`, until it meets one of `exits`
/// further along the line than the entry.
fn trace(
    hulls: &[Hull],
    entry: Crossing,
    turn: Turn,
    exits: &[Crossing],
    end: F,
    budget: &mut Budget,
) -> Result<Traced, OutOfSteps> {
    let mut h = entry.hull;
    let mut k = entry
        .edge
        .unwrap_or_else(|| nearest_edge(&hulls[h], entry.point));
    let first_edge = k;
    let mut pos = entry.point;
    let mut points = vec![entry.point];
    // The hull each step of the run lies along: `on[i]` for the step into `points[i]`.
    let mut on = vec![h];
    let corners: usize = hulls.iter().map(|h| h.points().len()).sum();
    let most = 4 * corners + 16;
    for moves in 0..most {
        budget.spend(1)?;
        // Each exit and each other hull is a box test (or as cheap) before any exact one.
        budget.spend_boxes((exits.len() + hulls.len()) as u64)?;
        let v = hulls[h].points();
        let n = v.len();
        let target = match turn {
            Turn::Ccw => f(v[(k + 1) % n]),
            Turn::Cw => f(v[k]),
        };
        let run = dist(pos, target);
        // The nearest of: the line leaving the union, or the outline running into another
        // hull. A tie goes to leaving.
        let mut best: Option<(f64, Event)> = None;
        for x in exits.iter().filter(|x| x.at > entry.at + 1e-9) {
            let (t, d) = nearest_on(pos, target, x.point);
            if d < 1e-3 && best.is_none_or(|b| t * run < b.0) {
                best = Some((t * run, Event::Leave(*x)));
            }
        }
        for (g, other) in hulls.iter().enumerate() {
            if g == h || !boxes_meet(pos, target, other.bounds()) {
                continue;
            }
            budget.spend(1)?;
            if !enters(pos, target, other) {
                continue;
            }
            let Some((t0, _, e0, _)) = clip(pos, target, other, 0.0) else {
                continue;
            };
            let at = lerp(pos, target, t0);
            let edge = e0.unwrap_or_else(|| nearest_edge(other, at));
            if best.is_none_or(|b| t0 * run < b.0 - 1e-6) {
                best = Some((t0 * run, Event::Switch { hull: g, edge, at }));
            }
        }
        // Back where it started before either: the outline closed without letting the
        // line out.
        if moves > 0 && h == entry.hull && k == first_edge {
            let (t, d) = nearest_on(pos, target, entry.point);
            if d < 1e-3 && t * run > 1e-6 && best.is_none_or(|b| t * run < b.0) {
                return Ok(shut_in(points, &on, end));
            }
        }
        on.push(h);
        match best.map(|b| b.1) {
            Some(Event::Leave(x)) => {
                points.push(x.point);
                return Ok(Traced::Left { points, at: x.at });
            }
            Some(Event::Switch { hull, edge, at }) => {
                points.push(at);
                pos = at;
                h = hull;
                k = edge;
            }
            None => {
                points.push(target);
                pos = target;
                k = match turn {
                    Turn::Ccw => (k + 1) % n,
                    Turn::Cw => (k + n - 1) % n,
                };
            }
        }
    }
    Ok(shut_in(points, &on, end))
}

/// The run cut at its point nearest `end`.
fn shut_in(points: Vec<F>, on: &[usize], end: F) -> Traced {
    let mut best = (f64::INFINITY, 0, points[0]);
    for (i, w) in points.windows(2).enumerate() {
        let (t, d) = nearest_on(w[0], w[1], end);
        if d < best.0 - 1e-6 {
            best = (d, i, lerp(w[0], w[1], t));
        }
    }
    let mut cut = points[..=best.1].to_vec();
    cut.push(best.2);
    let on = on[(best.1 + 1).min(on.len() - 1)];
    Traced::ShutIn { points: cut, on }
}

fn length(points: &[F]) -> f64 {
    points.windows(2).map(|w| dist(w[0], w[1])).sum()
}

/// The point at parameter `at` along the line.
fn at_param(line: &[F], at: f64) -> F {
    let i = (at.floor() as usize).min(line.len() - 2);
    lerp(line[i], line[i + 1], at - i as f64)
}

/// The length along the line between parameters `from` and `to`.
fn length_between(line: &[F], from: f64, to: f64) -> f64 {
    if to <= from {
        return 0.0;
    }
    let mut points = vec![at_param(line, from)];
    let first = from.floor() as usize + 1;
    let last = (to.ceil() as usize).saturating_sub(1);
    points.extend((first..=last).map(|i| line[i]));
    points.push(at_param(line, to));
    length(&points)
}

/// Walks the polyline `points` round `hulls`, taking `side` round each group of hulls
/// that overlap. Fails when the line starts inside a hull or the budget runs out.
pub fn walk(
    points: &[Point],
    hulls: &[Hull],
    side: Side,
    budget: &mut Budget,
) -> Result<Walk, WalkFail> {
    let line: Vec<F> = points.iter().map(|&p| f(p)).collect();
    if line.len() < 2 {
        return Ok(Walk {
            points: points.to_vec(),
            reached: true,
            touched: None,
            blocker: None,
        });
    }
    let start = line[0];
    for (h, hull) in hulls.iter().enumerate() {
        budget.spend(1)?;
        if enters(start, start, hull) {
            return Err(WalkFail::StartInside(h));
        }
    }
    let stretches = insides(&line, hulls, budget)?;
    let exits: Vec<Crossing> = stretches.iter().filter_map(|s| s.exit).collect();
    let end = *line.last().expect("two points");
    let mut out = vec![start];
    let mut done = 0.0;
    let mut touched: Option<(usize, usize)> = None;
    for stretch in &stretches {
        if stretch.entry.at < done {
            continue;
        }
        out.extend(corners_between(&line, done, stretch.entry.at));
        let turns: &[Turn] = match side {
            Side::Turn(t) => &[t][..],
            Side::Shorter => &[Turn::Ccw, Turn::Cw][..],
        };
        let mut runs = Vec::new();
        for &turn in turns {
            runs.push(trace(hulls, stretch.entry, turn, &exits, end, budget)?);
        }
        let run = choose(&line, runs, end);
        let first = stretch.entry.at.floor() as usize;
        match run {
            Traced::Left { points, at } => {
                out.extend(points);
                let last = (at.ceil() as usize).saturating_sub(1).max(first);
                touched = Some((touched.map_or(first, |t| t.0), last));
                done = at;
            }
            Traced::ShutIn { points, on } => {
                out.extend(points);
                touched = Some((touched.map_or(first, |t| t.0), line.len() - 2));
                return Ok(Walk {
                    points: tidy(&out),
                    reached: false,
                    touched,
                    blocker: Some(on),
                });
            }
        }
    }
    out.extend(corners_between(&line, done, (line.len() - 1) as f64));
    out.push(end);
    Ok(Walk {
        points: tidy(&out),
        reached: true,
        touched,
        blocker: None,
    })
}

/// The line's corners strictly after parameter `from` and before `to`, then the point at
/// `to` (left out when `to` is the line's end, which the caller adds).
fn corners_between(line: &[F], from: f64, to: f64) -> Vec<F> {
    let mut points: Vec<F> = (0..line.len())
        .filter(|&i| (i as f64) > from && (i as f64) < to)
        .map(|i| line[i])
        .collect();
    if to < (line.len() - 1) as f64 {
        points.push(at_param(line, to));
    }
    points
}

/// The better of the runs: one that lets the line out beats one shut in; of two that let
/// it out, the shorter to the later of their exits; of two shut in, the one ending nearer
/// the line's end. Ties go to the first.
fn choose(line: &[F], runs: Vec<Traced>, end: F) -> Traced {
    let far = runs
        .iter()
        .filter_map(|r| match r {
            Traced::Left { at, .. } => Some(*at),
            Traced::ShutIn { .. } => None,
        })
        .fold(f64::NEG_INFINITY, f64::max);
    let cost = |r: &Traced| match r {
        Traced::Left { points, at } => (0, length(points) + length_between(line, *at, far)),
        Traced::ShutIn { points, .. } => {
            let last = *points.last().expect("a run has points");
            (1, dist(last, end) * 1e3 + length(points) * 1e-3)
        }
    };
    let mut runs = runs.into_iter();
    let mut best = runs.next().expect("one run at least");
    let mut best_cost = cost(&best);
    for r in runs {
        let c = cost(&r);
        if c.0 < best_cost.0 || (c.0 == best_cost.0 && c.1 < best_cost.1 - 1e-6) {
            best = r;
            best_cost = c;
        }
    }
    best
}

/// The points rounded to the nanometre, with repeats and corners that do not turn removed.
fn tidy(points: &[F]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for &(x, y) in points {
        let p = Point::new(Nm(x.round() as i64), Nm(y.round() as i64));
        if out.last() != Some(&p) {
            out.push(p);
        }
    }
    let mut i = 1;
    while i + 1 < out.len() {
        let (a, b, c) = (out[i - 1], out[i], out[i + 1]);
        let turn = i128::from(b.x.0 - a.x.0) * i128::from(c.y.0 - b.y.0)
            - i128::from(b.y.0 - a.y.0) * i128::from(c.x.0 - b.x.0);
        if turn == 0 {
            out.remove(i);
            i = i.saturating_sub(1).max(1);
        } else {
            i += 1;
        }
    }
    out
}
