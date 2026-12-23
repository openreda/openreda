//! Arc corners: in `45_arc` and `90_arc`
//! each bend of the route is one arc tangent to both legs.
//!
//! The router works on corner points throughout, as in the straight modes: a rounded
//! corner is the point where its two legs would meet, with the largest radius its arc may
//! take ([`ArcCorner`]). Only the preview and the commit turn a line of such corners into
//! copper ([`fit`], then [`pieces`]):
//!
//! - **The radius shrinks to fit the legs.** A leg whose other end is rounded too gives
//!   each corner half of itself; a leg ending at the route's end, a Pad, a Via or a width
//!   change gives the corner all of it.
//! - **The floor is half the Track width.** A corner that can't fit even that stays sharp.
//! - **Where the arc would break a rule,** the radius shrinks to the largest that keeps it
//!   (by halving the step five times between the floor and the largest), and below the
//!   floor the corner stays sharp. The sharp corner was the router's, so it keeps them.
//! - **No straight piece is left a micro-segment long:** an arc that would leave a
//!   straight remainder that short ends shorter, so the remainder is longer than it. On a
//!   leg to the line's end the remainder is also longer than the Track width, so a free
//!   end's round cap stays off the arc (no `poor_connection`).

use reda_model::TrackGeometry;
use reda_model::geom::{Millideg, Nm, Point};
use schemars::JsonSchema;
use serde::Serialize;

/// A rounded corner of a line of points: the point where its legs meet, and the largest
/// centreline radius its arc may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ArcCorner {
    pub at: Point,
    pub radius: Nm,
}

/// The arc at a corner of a line: tangent to both legs, from where it leaves the leg into
/// the corner to where it joins the leg out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fillet {
    /// The corner's index in the line's points.
    pub vertex: usize,
    pub from: Point,
    pub to: Point,
    /// Counter-clockwise when positive, as an Arc Track's.
    pub sweep: Millideg,
    /// Its centreline radius.
    pub radius: Nm,
}

impl Fillet {
    /// The arc as a Track's geometry.
    pub fn geometry(&self) -> TrackGeometry {
        TrackGeometry::Arc {
            from: self.from,
            to: self.to,
            sweep: self.sweep,
        }
    }
}

/// What a corner of a line asks for: the largest radius, and the floor below which it
/// stays sharp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want {
    pub radius: Nm,
    pub floor: Nm,
}

/// How many times the radius step is halved between the floor and the largest radius
/// when an arc breaks a rule.
const SHRINKS: usize = 5;

fn f(p: Point) -> [f64; 2] {
    [p.x.0 as f64, p.y.0 as f64]
}

fn whole(p: [f64; 2]) -> Point {
    Point::new(Nm(p[0].round() as i64), Nm(p[1].round() as i64))
}

fn distance(a: Point, b: Point) -> f64 {
    ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64)
}

/// The signed turn at `at` from the leg in from `before` to the leg out to `after`, in
/// radians; `None` where the two run straight on (to the millidegree) or a leg has no
/// length.
pub fn turn(before: Point, at: Point, after: Point) -> Option<f64> {
    let (p, j, q) = (f(before), f(at), f(after));
    let (ax, ay) = (j[0] - p[0], j[1] - p[1]);
    let (bx, by) = (q[0] - j[0], q[1] - j[1]);
    if (ax == 0.0 && ay == 0.0) || (bx == 0.0 && by == 0.0) {
        return None;
    }
    let theta = (ax * by - ay * bx).atan2(ax * bx + ay * by);
    let millideg = (theta.to_degrees() * 1000.0).round();
    (millideg != 0.0).then_some(theta)
}

/// The arcs of `points`' corners. `want(i)` says what corner `i` asks for (`None` keeps
/// it sharp). The line's two ends are never rounded here, but an end that asks for an arc
/// is a rounded corner of a longer line, so it shares its leg. `micro` is the
/// micro-segment length no straight remainder may be within; `clear` says whether an arc
/// keeps the rules, and is asked only of an arc that fits its legs.
pub fn fit(
    points: &[Point],
    want: &dyn Fn(usize) -> Option<Want>,
    micro: Nm,
    clear: &mut dyn FnMut(usize, &TrackGeometry) -> bool,
) -> Vec<Fillet> {
    // The shortest straight remainder a leg may keep: more than a micro-segment, and on
    // a leg to the line's end, more than the Track width, so a free end's round cap
    // doesn't touch the arc's copper (a `poor_connection`).
    let legs = Legs {
        split: &|_| 0.5,
        least: &|_, shared, floor| {
            if shared {
                micro.0 as f64
            } else {
                (micro.0 as f64).max(2.0 * floor + 2.0)
            }
        },
        slop: 0.5,
    };
    fit_on(points, want, &legs, clear)
}

/// How [`fit_on`] shares out a line's legs. Leg `i` runs from point `i` to `i + 1`.
pub(crate) struct Legs<'a> {
    /// The part of leg `i` its first corner may take, where both its corners ask for an arc.
    pub split: &'a dyn Fn(usize) -> f64,
    /// The shortest straight remainder leg `i` may keep, given whether both its corners ask
    /// for an arc and the floor of the corner asking.
    pub least: &'a dyn Fn(usize, bool, f64) -> f64,
    /// A remainder shorter than this is none: the arc ends where its share of the leg does.
    pub slop: f64,
}

/// [`fit`] with each leg shared out as `legs` says.
pub(crate) fn fit_on(
    points: &[Point],
    want: &dyn Fn(usize) -> Option<Want>,
    legs: &Legs<'_>,
    clear: &mut dyn FnMut(usize, &TrackGeometry) -> bool,
) -> Vec<Fillet> {
    let n = points.len();
    let wants = |i: usize| want(i);
    let mut out = Vec::new();
    for i in 1..n.saturating_sub(1) {
        let Some(w) = wants(i) else {
            continue;
        };
        let (before, at, after) = (points[i - 1], points[i], points[i + 1]);
        let Some(theta) = turn(before, at, after) else {
            continue;
        };
        // Each leg: how much of it the corner may take, and where that ends.
        let leg = |index: usize, far: Point, shared: bool| {
            let length = distance(at, far);
            if shared {
                let (p, q) = (f(points[index]), f(points[index + 1]));
                let k = (legs.split)(index);
                let part = if index == i { k } else { 1.0 - k };
                (
                    length * part,
                    whole([p[0] + (q[0] - p[0]) * k, p[1] + (q[1] - p[1]) * k]),
                )
            } else {
                (length, far)
            }
        };
        let (shared_in, shared_out) = (wants(i - 1).is_some(), wants(i + 1).is_some());
        let (room_in, stop_in) = leg(i - 1, before, shared_in);
        let (room_out, stop_out) = leg(i, after, shared_out);
        let half = (theta.abs() / 2.0).tan();
        let floor = w.floor.0 as f64;
        let largest = (w.radius.0 as f64).min(room_in.min(room_out) / half);
        if largest < floor || half <= 0.0 {
            continue;
        }
        let least_in = (legs.least)(i - 1, shared_in, floor);
        let least_out = (legs.least)(i, shared_out, floor);
        // The arc of radius `r`, its ends on the legs; `None` when it leaves a straight
        // remainder that short and can't end shorter.
        let arc = |r: f64| -> Option<Fillet> {
            let along = |stop: Point, room: f64, least: f64| -> Option<Point> {
                let mut t = r * half;
                let left = room - t;
                if left < legs.slop {
                    return Some(stop);
                }
                if left <= least {
                    t = room - least - 1.0;
                    if t < floor * half {
                        return None;
                    }
                }
                let (j, s) = (f(at), f(stop));
                let k = t / room;
                Some(whole([j[0] + (s[0] - j[0]) * k, j[1] + (s[1] - j[1]) * k]))
            };
            let (from, to) = (
                along(stop_in, room_in, least_in)?,
                along(stop_out, room_out, least_out)?,
            );
            (from != to).then(|| Fillet {
                vertex: i,
                from,
                to,
                sweep: Millideg((theta.to_degrees() * 1000.0).round() as i64),
                radius: Nm(r.round() as i64),
            })
        };
        let mut keeps = |r: f64| arc(r).filter(|a| clear(i, &a.geometry()));
        let found = match keeps(largest) {
            Some(a) => Some(a),
            None => keeps(floor).map(|low| {
                let (mut ok, mut lo, mut hi) = (low, floor, largest);
                for _ in 0..SHRINKS {
                    let mid = (lo + hi) / 2.0;
                    match keeps(mid) {
                        Some(a) => {
                            ok = a;
                            lo = mid;
                        }
                        None => hi = mid,
                    }
                }
                ok
            }),
        };
        out.extend(found);
    }
    out
}

/// One piece of a rounded line: a straight stretch of segment `i` (from point `i` to
/// `i + 1`), or the arc at corner `i`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Segment(usize),
    Corner(usize),
}

/// The copper of `points` with `fillets` at their corners, in order along it: each
/// segment's straight stretch between the arcs, and each arc. Stretches of no length are
/// left out.
///
/// A straight of a few nanometres, left by the rounding of an arc's ends or of a point
/// on a Rule Area's edge to the nanometre, goes: the piece before it (an arc or a line)
/// reaches on to its end, or else the piece after it starts at its start. Else, where
/// Tracks join with no Via (at an edge), it is a micro-segment, or a 0° join where it
/// runs backwards.
pub fn pieces(points: &[Point], fillets: &[Fillet]) -> Vec<(Part, TrackGeometry)> {
    let at = |i: usize| fillets.iter().find(|f| f.vertex == i);
    let mut out = Vec::new();
    let mut start = None;
    for i in 0..points.len().saturating_sub(1) {
        if i > 0
            && let Some(fillet) = at(i)
        {
            let arc = Fillet {
                from: start.take().unwrap_or(fillet.from),
                ..*fillet
            };
            out.push((Part::Corner(i), arc.geometry()));
        }
        let from = start
            .take()
            .unwrap_or_else(|| at(i).map_or(points[i], |f| f.to));
        let to = at(i + 1).map_or(points[i + 1], |f| f.from);
        if from == to {
            continue;
        }
        let (dx, dy) = (i128::from(to.x.0 - from.x.0), i128::from(to.y.0 - from.y.0));
        if dx * dx + dy * dy <= ROUNDING * ROUNDING {
            match out.last_mut() {
                Some((
                    _,
                    TrackGeometry::Arc { to: end, .. } | TrackGeometry::Line { to: end, .. },
                )) if *end == from => {
                    *end = to;
                    continue;
                }
                _ if i + 2 < points.len() || at(i + 1).is_some() => {
                    start = Some(from);
                    continue;
                }
                _ => {}
            }
        }
        out.push((Part::Segment(i), TrackGeometry::Line { from, to }));
    }
    out
}

/// The corners of a straight line, with no arcs, as [`pieces`] lays it: a straight of
/// [`ROUNDING`] or less joins the piece before it, or the first the piece after.
pub(crate) fn laid_corners(points: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for (i, &q) in points.iter().enumerate() {
        let Some(&last) = out.last() else {
            out.push(q);
            continue;
        };
        if q == last {
            continue;
        }
        let (dx, dy) = (i128::from(q.x.0 - last.x.0), i128::from(q.y.0 - last.y.0));
        if dx * dx + dy * dy <= ROUNDING * ROUNDING {
            if out.len() > 1 {
                *out.last_mut().expect("a point") = q;
                continue;
            }
            if i + 1 < points.len() {
                continue;
            }
        }
        out.push(q);
    }
    out
}

/// The longest straight, in nanometres, the piece before or after takes in: the rounding
/// of a point slid onto an edge and of the rails either side of it can leave a few.
const ROUNDING: i128 = 5;

/// The rounded corners recorded for `points` in `corners`, as [`fit`] asks for them: each
/// point found there by place, with a floor of half of `width`.
pub fn recorded(corners: &[ArcCorner], width: Nm) -> impl Fn(Point) -> Option<Want> + '_ {
    move |p| {
        corners.iter().find(|c| c.at == p).map(|c| Want {
            radius: c.radius,
            floor: Nm(width.0 / 2),
        })
    }
}

/// A point of an arc, every `step` radians at most, for drawing it: its ends exact.
pub fn chords(geometry: &TrackGeometry, step: f64) -> Vec<Point> {
    let (from, to) = geometry.ends();
    let Some(core) = geometry.arc() else {
        return vec![from, to];
    };
    let n = ((core.sweep.abs() / step).ceil() as usize).max(1);
    let mut out = vec![from];
    for k in 1..n {
        out.push(whole(core.at(k as f64 / n as f64)));
    }
    out.push(to);
    out
}
