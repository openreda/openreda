//! The Hugging Style (`pcb.route.hugging_style`): how the corners of a line that something
//! moved are made again.
//!
//! The router moves a line as its sharp corners ([`super::bends`]). [`refit`] then gives
//! each corner its shape:
//!
//! - **A corner still in its place**, between legs that still run as they did, stays as it
//!   was, sharp or an arc: nothing touched it. Its arc is made smaller only where it would
//!   break a rule.
//! - **Round something curved** (`mixed`, `rounded`): where both legs of a corner touch a
//!   circle about a Via, a round Pad or an arc (one another moved line has now, too), at
//!   the clearance from it, the arc is that circle's. So a line walked round a Via's eight
//!   sided hull lies on one arc about the Via, and the next line in a stack on one about
//!   the same centre.
//! - **An arc that moved** (`mixed`, `rounded`): a corner that turns between the same two
//!   directions as an arc the line had takes that arc's radius.
//! - **Any other corner** is sharp, or in `rounded` an arc of `pcb.route.arc_radius`.
//!
//! Each arc shrinks to fit its legs and the rules, as the Track Tool's own do
//! ([`arcs::fit`]), down to half the Track width, and in `mixed` down to
//! `pcb.route.min_arc_ratio` Track widths; below that the corner is sharp. Where two arcs
//! want more of a leg than it has, one that stayed goes first, then one round something
//! curved. Neighbouring arcs of one circle are joined into one.

use reda_model::geom::grown::{Core, Shape};
use reda_model::geom::{Bounds, Nm, Point};
use reda_model::{PcbDocument, TrackGeometry, Uuid};
use rstar::AABB;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::arcs::{self, Want};
use super::bends::{Bend, cross, dot};
use super::smoothing::micro_segment;
use super::tally::Tally;
use super::{ARC_RADIUS, Pushed, push};
use crate::copper::shape::BoardShape as _;
use crate::copper::{Copper, Item};

/// How pushed neighbours and slid Tracks corner. Kept in `pcb.route.hugging_style`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum HuggingStyle {
    /// Corners are always straight segments.
    #[serde(rename = "45")]
    Deg45,
    /// Straight corners against straight obstacles, arcs against curved ones.
    #[default]
    #[serde(rename = "mixed")]
    Mixed,
    /// An arc at every corner the move touches.
    #[serde(rename = "rounded")]
    Rounded,
}

impl HuggingStyle {
    /// The style `/` goes to next: `45`, `mixed`, `rounded`.
    pub fn next(self) -> HuggingStyle {
        match self {
            HuggingStyle::Deg45 => HuggingStyle::Mixed,
            HuggingStyle::Mixed => HuggingStyle::Rounded,
            HuggingStyle::Rounded => HuggingStyle::Deg45,
        }
    }
}

/// How the corners something moved are made again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hugging {
    pub style: HuggingStyle,
    /// `pcb.route.min_arc_ratio`: the smallest radius in `mixed`, in Track widths.
    pub min_arc_ratio: f64,
    /// `pcb.route.arc_radius`: the largest radius at a corner with nothing curved in it.
    pub arc_radius: Nm,
}

impl Default for Hugging {
    /// The shipped Preferences.
    fn default() -> Hugging {
        Hugging {
            style: HuggingStyle::Mixed,
            min_arc_ratio: 1.0,
            arc_radius: ARC_RADIUS,
        }
    }
}

/// `min_arc_ratio`'s shipped value, for a Command's param.
pub fn min_arc_ratio() -> f64 {
    Hugging::default().min_arc_ratio
}

/// `arc_radius`'s shipped value, for a Command's param.
pub fn arc_radius() -> reda_command::Length {
    reda_command::Length(ARC_RADIUS)
}

/// What a line's corners are made again against.
pub(super) struct Around<'a> {
    pub copper: &'a Copper,
    pub pcb: &'a PcbDocument,
    /// The copper of what pushes, `(layer, net, shape)`.
    pub route: &'a [(Uuid, Option<Uuid>, Shape)],
    /// Board objects left out of every check.
    pub hidden: &'a [Uuid],
    pub hugging: Hugging,
}

/// How close, in nanometres, the two legs of a corner must be to touching one circle.
const ON_CIRCLE: f64 = 20.0;

/// How much further from a curved obstacle than the clearance a line round it may run and
/// still hug it: what a walk's slack and its rounding add.
const LOOSE: f64 = 1000.0;

/// A straight remainder of a leg this short, in nanometres, is rounding.
const ROUNDING: f64 = 5.0;

/// What a corner is made into.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ask {
    Sharp,
    /// Bend `.0` the line had, as it is.
    Keep(usize),
    /// An arc of at most this radius.
    Arc {
        radius: f64,
        /// It lies on a circle about something curved.
        round: bool,
    },
}

/// Gives line `which` of `pushed`, whose corners moved from `was` (its points and bends
/// then), its bends again. The other lines are where they are in `pushed`. Each check's
/// work goes in `tally`.
pub(super) fn refit(
    around: &Around<'_>,
    pushed: &mut [Pushed],
    which: usize,
    was: (&[Point], &[Bend]),
    tally: &Tally,
) {
    pushed[which].bends.clear();
    let line = &pushed[which];
    let points = line.points.clone();
    let n = points.len();
    if line.via.is_some() || n < 3 {
        return;
    }
    let mut asks = asks(around, pushed, which, was, tally);
    if asks.iter().all(|a| *a == Ask::Sharp) {
        return;
    }
    let width = line.width.0 as f64;
    let floor = match around.hugging.style {
        HuggingStyle::Mixed => (around.hugging.min_arc_ratio * width).max(width / 2.0),
        _ => width / 2.0,
    };
    let micro = micro_segment(around.pcb, line.net).0 as f64;
    let (layer, net) = (line.layer, line.net);
    let clear = {
        let on_board = push::geometry_clear(
            around.copper,
            around.pcb,
            pushed,
            which,
            around.hidden,
            tally,
        );
        let track = (layer, line.width, net);
        move |g: &TrackGeometry| {
            on_board(g)
                && !push::too_close(
                    around.pcb,
                    track,
                    Shape::track(g, track.1),
                    around.route,
                    tally,
                )
        }
    };
    // An arc that stayed where it was may be too close now, where its corner is not: the
    // corner lies outside it.
    for (b, bend) in was.1.iter().enumerate() {
        if asks.contains(&Ask::Keep(b)) && !clear(&bend.arc) {
            let again = match (around.hugging.style, bend.arc.arc()) {
                (HuggingStyle::Mixed | HuggingStyle::Rounded, Some(arc)) => Ask::Arc {
                    radius: arc.radius,
                    round: false,
                },
                _ => Ask::Sharp,
            };
            for ask in asks.iter_mut().filter(|a| **a == Ask::Keep(b)) {
                *ask = again;
            }
        }
    }
    let half_turn = |i: usize| {
        arcs::turn(points[i - 1], points[i], points[i + 1]).map_or(0.0, |t| (t.abs() / 2.0).tan())
    };
    // How much of the leg `beside` corner `i` its arc wants, and how much it matters.
    let need = |i: usize, after: bool| -> (f64, u8) {
        match asks[i] {
            Ask::Sharp => (0.0, 0),
            Ask::Arc { radius, round } => (radius * half_turn(i), 1 + u8::from(round)),
            Ask::Keep(b) => {
                let (from, to) = was.1[b].arc.ends();
                (distance(points[i], if after { to } else { from }), 3)
            }
        }
    };
    let split = |i: usize| -> f64 {
        let length = distance(points[i], points[i + 1]);
        let ((a, first), (b, second)) = (need(i, true), need(i + 1, false));
        let share = |x: f64| (x / length).clamp(0.0, 1.0);
        if a + b <= length + ROUNDING {
            if a + b > 0.0 { a / (a + b) } else { 0.5 }
        } else if first > second {
            share(a)
        } else if second > first {
            1.0 - share(b)
        } else if a <= length / 2.0 {
            share(a)
        } else if b <= length / 2.0 {
            1.0 - share(b)
        } else {
            0.5
        }
    };
    let want = |i: usize| match asks.get(i)? {
        Ask::Sharp => None,
        // Its share of its legs, and no arc made.
        Ask::Keep(_) => Some(Want {
            radius: Nm(0),
            floor: Nm(1),
        }),
        Ask::Arc { radius, .. } => Some(Want {
            radius: Nm(radius.floor() as i64),
            floor: Nm(floor.ceil() as i64),
        }),
    };
    let legs = arcs::Legs {
        split: &split,
        least: &|i, shared, _| {
            if !shared && (i == 0 || i + 2 == n) {
                micro.max(width + 2.0)
            } else {
                micro
            }
        },
        slop: ROUNDING,
    };
    let mut bends: Vec<Bend> = arcs::fit_on(&points, &want, &legs, &mut |_, g| clear(g))
        .iter()
        .map(|f| Bend {
            first: f.vertex,
            last: f.vertex,
            arc: f.geometry(),
        })
        .collect();
    for (b, bend) in was.1.iter().enumerate() {
        if let Some(first) = asks.iter().position(|a| *a == Ask::Keep(b)) {
            bends.push(Bend {
                first,
                last: first + bend.last - bend.first,
                arc: bend.arc,
            });
        }
    }
    bends.sort_by_key(|b| b.first);
    let kept = |b: &Bend| matches!(asks[b.first], Ask::Keep(_));
    close_up(&points, &mut bends, &kept);
    let mut joined: Vec<Bend> = Vec::new();
    for bend in bends {
        if let Some(last) = joined.last_mut()
            && last.last + 1 == bend.first
            && !(kept(last) || kept(&bend))
            && last.arc.ends().1 == bend.arc.ends().0
            && let Some(arc) = crate::arc_track::merged(&last.arc, &bend.arc, bend.arc.ends().0)
            && clear(&arc)
        {
            (last.last, last.arc) = (bend.last, arc);
            continue;
        }
        joined.push(bend);
    }
    drop(clear);
    pushed[which].bends = joined;
}

/// Takes the few nanometres rounding leaves between two arcs, or an arc and its leg's end,
/// into an arc that was made here.
fn close_up(points: &[Point], bends: &mut [Bend], kept: &impl Fn(&Bend) -> bool) {
    let near = |a: Point, b: Point| a != b && distance(a, b) <= ROUNDING;
    for i in 0..bends.len() {
        let (from, to) = bends[i].arc.ends();
        let before = match i.checked_sub(1).map(|j| bends[j]) {
            Some(b) if b.last + 1 == bends[i].first => b.arc.ends().1,
            _ => points[bends[i].first - 1],
        };
        let after = points[bends[i].last + 1];
        let next = bends.get(i + 1).filter(|b| b.first == bends[i].last + 1);
        let after = match next {
            Some(b) if kept(b) => b.arc.ends().0,
            Some(_) => to,
            None => after,
        };
        if kept(&bends[i]) {
            continue;
        }
        if let TrackGeometry::Arc { from: a, to: b, .. } = &mut bends[i].arc {
            if near(before, from) {
                *a = before;
            }
            if near(to, after) {
                *b = after;
            }
        }
    }
}

/// What each corner of line `which` asks for; its two ends are sharp.
fn asks(
    around: &Around<'_>,
    pushed: &[Pushed],
    which: usize,
    (old, old_bends): (&[Point], &[Bend]),
    tally: &Tally,
) -> Vec<Ask> {
    let line = &pushed[which];
    let points = &line.points;
    let n = points.len();
    let bend_of = |i: usize| (old_bends.iter()).position(|b| (b.first..=b.last).contains(&i));
    let radius_of = |b: usize| old_bends[b].arc.arc().map(|a| a.radius);
    tally.boxes((n * old.len()) as u64);
    // The corner of the old line each corner still is, its legs still running as they did.
    let same: Vec<Option<usize>> = (0..n)
        .map(|j| {
            if j == 0 || j + 1 == n {
                return None;
            }
            (1..old.len().saturating_sub(1)).find(|&i| {
                old[i] == points[j]
                    && same_way(points[j], old[i - 1], points[j - 1])
                    && same_way(points[j], old[i + 1], points[j + 1])
            })
        })
        .collect();
    let mut asks = vec![Ask::Sharp; n];
    let mut used = vec![false; old.len()];
    let mut moved = vec![false; n];
    for j in 1..n - 1 {
        let Some(i) = same[j] else {
            moved[j] = true;
            continue;
        };
        used[i] = true;
        let Some(b) = bend_of(i) else { continue };
        let bend = &old_bends[b];
        // All of it, with room for its ends on the legs.
        let first = j - (i - bend.first).min(j);
        let whole = (bend.first..=bend.last)
            .enumerate()
            .all(|(k, i)| same.get(first + k) == Some(&Some(i)));
        let fits = whole && {
            let last = first + bend.last - bend.first;
            let (from, to) = bend.arc.ends();
            let reaches = |leg: (Point, Point), end: Point| {
                distance(leg.0, end) <= distance(leg.0, leg.1) + 1.0
            };
            first > 0
                && last + 1 < n
                && reaches((points[first], points[first - 1]), from)
                && reaches((points[last], points[last + 1]), to)
        };
        if fits {
            asks[j] = Ask::Keep(b);
        } else {
            used[i] = false;
            moved[j] = true;
        }
    }
    // Two arcs that stayed can no longer both fit on a leg that got shorter.
    for j in 1..n - 1 {
        if let (Ask::Keep(a), Ask::Keep(b)) = (asks[j], asks[j + 1])
            && a != b
        {
            let (end, start) = (old_bends[a].arc.ends().1, old_bends[b].arc.ends().0);
            let leg = distance(points[j], points[j + 1]);
            if distance(points[j], end) + distance(points[j + 1], start) > leg + 2.0 {
                for (ask, m) in asks.iter_mut().zip(&mut moved) {
                    if *ask == Ask::Keep(b) {
                        (*ask, *m) = (Ask::Sharp, true);
                    }
                }
            }
        }
    }
    if around.hugging.style == HuggingStyle::Deg45 {
        return asks;
    }
    for j in (1..n - 1).filter(|&j| moved[j]) {
        let (a, p, b) = (points[j - 1], points[j], points[j + 1]);
        if arcs::turn(a, p, b).is_none() {
            continue;
        }
        if let Some(radius) = hugged(around, pushed, which, (a, p, b), tally) {
            asks[j] = Ask::Arc {
                radius,
                round: true,
            };
            continue;
        }
        let survivor = (1..old.len().saturating_sub(1)).find(|&i| {
            !used[i]
                && bend_of(i).is_some()
                && parallel((old[i - 1], old[i]), (a, p))
                && parallel((old[i], old[i + 1]), (p, b))
        });
        let radius = match survivor {
            Some(i) => {
                used[i] = true;
                bend_of(i).and_then(radius_of)
            }
            None if around.hugging.style == HuggingStyle::Rounded => {
                Some(around.hugging.arc_radius.0 as f64)
            }
            None => None,
        };
        if let Some(radius) = radius {
            asks[j] = Ask::Arc {
                radius,
                round: false,
            };
        }
    }
    asks
}

/// The radius of the arc about something curved that both legs of the corner `p` of line
/// `which`, from `a` and on to `b`, touch at the clearance.
fn hugged(
    around: &Around<'_>,
    pushed: &[Pushed],
    which: usize,
    (a, p, b): (Point, Point, Point),
    tally: &Tally,
) -> Option<f64> {
    let line = &pushed[which];
    let half = line.width.0 as f64 / 2.0;
    let reach = super::board::reach(around.pcb).0;
    let (to_a, to_b) = (unit(p, a), unit(p, b));
    // The circle may touch a leg's line past the leg's end: the arc is then smaller.
    let near = 2.0 * distance(p, a).min(distance(p, b));
    // How far off its obstacle a circle of the corner runs, and its radius. `outer` is the
    // obstacle's radius, `inner` the radius of a curve's inside, which a line may hug too.
    let touch = |centre: [f64; 2], outer: f64, inner: Option<f64>| -> Option<(f64, f64)> {
        let c = [centre[0] - p.x.0 as f64, centre[1] - p.y.0 as f64];
        let (x, y) = (cross(to_a, c), cross(to_b, c));
        let on_both = x * y < 0.0
            && (x.abs() - y.abs()).abs() <= ON_CIRCLE
            && [dot(to_a, c), dot(to_b, c)].iter().all(|t| *t > 0.0);
        if !on_both {
            return None;
        }
        let d = (x.abs() + y.abs()) / 2.0;
        let gap = [Some(d - half - outer), inner.map(|r| r - d - half)]
            .into_iter()
            .flatten()
            .find(|gap| (-1.0..=reach as f64 + LOOSE).contains(gap))?;
        Some((gap, d))
    };
    let mut best: Option<(f64, f64)> = None;
    let mut take = |found: Option<(f64, f64)>| {
        if let Some((gap, d)) = found
            && best.is_none_or(|(g, _)| gap < g)
        {
            best = Some((gap, d));
        }
    };
    let mut curve = |g: &TrackGeometry, width: Nm| {
        if let Some(arc) = g.arc() {
            let w = width.0 as f64 / 2.0;
            take(touch(arc.centre, arc.radius + w, Some(arc.radius - w)));
        }
    };
    let own = |net: Option<Uuid>| net.is_some() && net == line.net;
    let grow = reach + line.width.0;
    let toward = |u: [f64; 2]| {
        Point::new(
            Nm(p.x.0 + (u[0] * near) as i64),
            Nm(p.y.0 + (u[1] * near) as i64),
        )
    };
    let area = Bounds::of_points([p, toward(to_a), toward(to_b)]).expect("three points");
    let area = AABB::from_corners(
        [area.min.x.0 - grow, area.min.y.0 - grow],
        [area.max.x.0 + grow, area.max.y.0 + grow],
    );
    let gone = |item: Item| {
        around.hidden.contains(&item.object())
            || pushed
                .iter()
                .any(|l| l.objects().any(|o| o == item.object()))
    };
    let mut discs: Vec<([f64; 2], f64)> = Vec::new();
    let mut disc = |shape: &Shape| {
        for prim in &shape.prims {
            if let Core::Seg(c, d) = prim.core
                && c == d
            {
                discs.push(([c[0] as f64, c[1] as f64], prim.radius as f64));
            }
        }
    };
    let mut read = 0;
    for (item, shape) in around.copper.pieces_in(line.layer, area) {
        read += 1;
        if own(around.copper.net(item)) || gone(item) {
            continue;
        }
        match item {
            Item::Track { uuid } => {
                if let Some(t) = around.pcb.track(uuid) {
                    curve(&t.geometry, t.width);
                }
            }
            _ if shape.prims.len() == 1 => disc(shape),
            _ => {}
        }
    }
    for (item, net, _, shape) in around.copper.bores_in(line.layer, area) {
        read += 1;
        if !own(net) && !gone(item) {
            disc(shape);
        }
    }
    for hole in around.copper.bare_holes() {
        read += 1;
        disc(&hole.shape);
    }
    for (_, _, shape) in (around.route.iter()).filter(|(l, net, _)| *l == line.layer && !own(*net))
    {
        read += 1;
        disc(shape);
    }
    for (_, other) in (pushed.iter().enumerate()).filter(|(i, o)| *i != which && !own(o.net)) {
        read += 1;
        match &other.via {
            Some(_) => {
                for (layer, shape) in other.copper() {
                    if layer == line.layer {
                        disc(&shape);
                    }
                }
            }
            None if other.layer == line.layer => {
                for bend in &other.bends {
                    curve(&bend.arc, other.width);
                }
            }
            None => {}
        }
    }
    for (centre, radius) in discs {
        take(touch(centre, radius, None));
    }
    tally.boxes(read);
    best.map(|(_, d)| d)
}

fn distance(a: Point, b: Point) -> f64 {
    ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64)
}

/// The direction from `a` to `b`, of length one.
fn unit(a: Point, b: Point) -> [f64; 2] {
    let d = distance(a, b).max(1.0);
    [(b.x.0 - a.x.0) as f64 / d, (b.y.0 - a.y.0) as f64 / d]
}

/// Whether the legs from `p` to `a` and to `b` run the same way: the end of the shorter
/// lies on the longer, to rounding.
fn same_way(p: Point, a: Point, b: Point) -> bool {
    let (u, v) = (unit(p, a), unit(p, b));
    let short = distance(p, a).min(distance(p, b));
    dot(u, v) > 0.0 && cross(u, v).abs() * short <= 2.0
}

/// Whether two segments run the same way, within a tenth of a degree.
fn parallel(a: (Point, Point), b: (Point, Point)) -> bool {
    let (u, v) = (unit(a.0, a.1), unit(b.0, b.1));
    dot(u, v) > 0.0 && cross(u, v).abs() < 1.75e-3
}
