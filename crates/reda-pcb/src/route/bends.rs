//! A line's corners and its arcs, two ways of seeing one line.
//! The router moves lines of corner points.
//! An Arc Track in a line is one of its corners there: the point where its two tangents
//! meet, or where it turns further than its corner's copper has room for, a few such
//! points round it. [`corners`] makes a line's corners and [`Bend`]s from its Tracks, and
//! [`pieces`] the copper from those.

use reda_model::TrackGeometry;
use reda_model::geom::{Nm, Point};
use schemars::JsonSchema;
use serde::Serialize;

/// An arc that rounds one corner of a line, or a run of them on one circle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Bend {
    /// The first and the last corner it rounds, by their index in the line's points.
    pub first: usize,
    pub last: usize,
    /// The arc, running as the line does.
    pub arc: TrackGeometry,
}

/// The copper of the line through `points` with its corners rounded by `bends` (in order
/// along it): its straight stretches and its arcs, from its start to its end.
pub fn pieces(points: &[Point], bends: &[Bend]) -> Vec<TrackGeometry> {
    let mut out = Vec::with_capacity(points.len() + bends.len());
    let Some(&start) = points.first() else {
        return out;
    };
    let (mut at, mut next) = (start, 1);
    let line = |out: &mut Vec<TrackGeometry>, at: &mut Point, to: Point| {
        if *at != to {
            out.push(TrackGeometry::Line { from: *at, to });
            *at = to;
        }
    };
    for bend in bends {
        for &p in &points[next.min(bend.first)..bend.first] {
            line(&mut out, &mut at, p);
        }
        let (from, to) = bend.arc.ends();
        line(&mut out, &mut at, from);
        out.push(bend.arc);
        (at, next) = (to, bend.last + 1);
    }
    for &p in &points[next.min(points.len())..] {
        line(&mut out, &mut at, p);
    }
    out
}

/// The length of a piece along it, an arc's along its curve, in nanometres.
pub fn length(piece: &TrackGeometry) -> f64 {
    let (a, b) = piece.ends();
    piece.arc().map_or_else(
        || ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64),
        |arc| arc.radius * arc.sweep.abs(),
    )
}

/// `piece` run the other way.
pub fn reversed(piece: &TrackGeometry) -> TrackGeometry {
    match *piece {
        TrackGeometry::Line { from, to } => TrackGeometry::Line { from: to, to: from },
        TrackGeometry::Arc { from, to, sweep } => TrackGeometry::Arc {
            from: to,
            to: from,
            sweep: -sweep,
        },
    }
}

/// How far a point rounded to whole nanometres may lie off a leg and still be on it.
const ON_LEG: f64 = 3.0;

/// The corners of the line whose copper is `laid`, end to end, and its arcs as bends: each
/// arc has a corner for every `step` radians it turns, on its tangents, so its legs run
/// straight on into them. A joint that does not turn otherwise stays a corner, as does one
/// where an arc meets a straight at an angle.
pub fn corners(laid: &[TrackGeometry], step: f64) -> (Vec<Point>, Vec<Bend>) {
    let mut points: Vec<Point> = laid.first().map(|g| g.ends().0).into_iter().collect();
    let mut bends = Vec::new();
    let is_arc = |k: usize| laid[k].arc().is_some();
    for (k, piece) in laid.iter().enumerate() {
        let (from, to) = piece.ends();
        let Some(arc) = piece.arc() else {
            if k > 0 && is_arc(k - 1) && on_leg(points[points.len() - 2], from, to) {
                points.pop();
            }
            points.push(to);
            continue;
        };
        let tangent = |end: [f64; 2]| {
            let s = arc.sweep.signum();
            let r = [end[0] - arc.centre[0], end[1] - arc.centre[1]];
            octant([-r[1] * s, r[0] * s], arc.radius * 5e-5)
        };
        // The leg's own direction where the arc is tangent to it, so a corner on a
        // straight at 45° lies on it exactly.
        let beside = |j: Option<usize>, tangent: [f64; 2]| {
            let (a, b) = j
                .filter(|&j| j < laid.len() && !is_arc(j))
                .map(|j| laid[j].ends())?;
            let d = [(b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64];
            let d = (d[0].hypot(d[1]) > 1000.0).then(|| octant(d, 2.0))?;
            (cross(d, tangent).abs() < 1e-3 && dot(d, tangent) > 0.0).then_some(d)
        };
        let (into, out) = (tangent(arc.from), tangent(arc.to));
        let into = beside(k.checked_sub(1), into).unwrap_or(into);
        let out = beside(Some(k + 1), out).unwrap_or(out);
        let tips = tips(&arc, into, out, step);
        if k > 0 && on_leg(points[points.len() - 2], from, tips[0]) {
            points.pop();
        }
        let first = points.len();
        points.extend(&tips);
        bends.push(Bend {
            first,
            last: points.len() - 1,
            arc: *piece,
        });
        points.push(to);
    }
    (points, bends)
}

/// The corners of the outline round `arc` between its end tangents, which run `into` and
/// `out`: one for each `step` it turns, and one for the rest.
fn tips(
    arc: &reda_model::geom::grown::ArcCore,
    into: [f64; 2],
    out: [f64; 2],
    step: f64,
) -> Vec<Point> {
    let total = arc.sweep.abs();
    let whole = (total / step + 1e-6).floor();
    let rest = total - whole * step;
    let turns: Vec<f64> = match whole as usize {
        0 => vec![total],
        n if rest < 0.02 => vec![total / n as f64; n],
        n => std::iter::repeat_n(step, n).chain([rest]).collect(),
    };
    let reach = |turn: f64| arc.radius * (turn / 2.0).tan();
    if let [turn] = turns[..] {
        // Where the two legs meet.
        let k = cross(into, out);
        let t = if k.abs() < 1e-6 {
            reach(turn)
        } else {
            cross([arc.to[0] - arc.from[0], arc.to[1] - arc.from[1]], out) / k
        };
        return vec![nearest([
            arc.from[0] + into[0] * t,
            arc.from[1] + into[1] * t,
        ])];
    }
    let n = turns.len();
    let mut turned = 0.0;
    (turns.iter().enumerate())
        .map(|(i, &turn)| {
            let at = arc.start + arc.sweep.signum() * (turned + turn / 2.0);
            turned += turn;
            let t = reach(turn);
            nearest(if i == 0 {
                [arc.from[0] + into[0] * t, arc.from[1] + into[1] * t]
            } else if i + 1 == n {
                [arc.to[0] - out[0] * t, arc.to[1] - out[1] * t]
            } else {
                let r = arc.radius / (turn / 2.0).cos();
                [arc.centre[0] + at.cos() * r, arc.centre[1] + at.sin() * r]
            })
        })
        .collect()
}

/// Whether `p` lies on the leg from `a` to `b`, to rounding.
fn on_leg(a: Point, p: Point, b: Point) -> bool {
    let (d, q) = (
        [(b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64],
        [(p.x.0 - a.x.0) as f64, (p.y.0 - a.y.0) as f64],
    );
    let length = d[0].hypot(d[1]);
    length > 0.0
        && cross(d, q).abs() <= ON_LEG * length
        && (-ON_LEG * length..=(length + ON_LEG) * length).contains(&dot(d, q))
}

/// `d` at length one, and exactly along an axis or a diagonal where it strays from it by
/// no more than `stray`.
fn octant(d: [f64; 2], stray: f64) -> [f64; 2] {
    let (x, y) = (d[0].abs(), d[1].abs());
    let half = std::f64::consts::FRAC_1_SQRT_2;
    if y <= stray {
        [d[0].signum(), 0.0]
    } else if x <= stray {
        [0.0, d[1].signum()]
    } else if (x - y).abs() <= stray {
        [d[0].signum() * half, d[1].signum() * half]
    } else {
        let length = x.hypot(y);
        [d[0] / length, d[1] / length]
    }
}

pub(super) fn cross(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

pub(super) fn dot(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn nearest(p: [f64; 2]) -> Point {
    Point::new(Nm(p[0].round() as i64), Nm(p[1].round() as i64))
}
