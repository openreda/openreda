//! Whether a prism's profile is one closed outline that doesn't cross itself,
//! and whether the loops of a mark
//! are one outline with holes in it (package-v2/README.md#flat-marks). Straight edges are
//! compared in exact integers; arcs in binary64, where a crossing shallower than the
//! package's tolerance is taken for a tangent rounded to whole nm.

use crate::geometry::{Corner, Prism};
use crate::issue::Code;
use crate::solid::{arc_radius, arc_sweep, edges, radius_mismatch, wall_distance};

/// What is wrong with a profile: the rule, the corner it starts at, and why.
pub(crate) type Fault = (Code, usize, String);

/// How far apart an arc's two radii can be in nm, only because its ends and its centre are
/// whole nm: each of the three points is off by up to half a diagonal, the centre for both.
const ROUNDING: f64 = 2.0 * std::f64::consts::SQRT_2;

/// Everything wrong with `prism`'s profile, crossings only once its edges are sound.
pub(crate) fn check(prism: &Prism, tolerance: i64) -> Vec<Fault> {
    let mut faults = Vec::new();
    for (i, (corner, next)) in edges(prism).enumerate() {
        if corner.at == next.at {
            let why = match corner.arc {
                Some(_) => "the arc is a whole turn; use a cylinder, or two arcs",
                None => "the edge has no length",
            };
            faults.push((Code::GeometryProfile, i, why.to_owned()));
        } else if let Some(arc) = corner.arc {
            let off = radius_mismatch(&arc, corner.at, next.at);
            if arc.centre == corner.at || arc.centre == next.at {
                faults.push((Code::GeometryProfile, i, "the arc has no radius".to_owned()));
            } else if off > tolerance as f64 + ROUNDING {
                let why = format!("the arc's ends are {off:.1} nm apart in radius");
                faults.push((Code::GeometryProfile, i, why));
            }
        }
    }
    if !faults.is_empty() {
        return faults;
    }
    if let Some((i, j)) = crossing(prism, tolerance as f64) {
        let why = format!("the edge from corner {i} meets the one from corner {j}");
        return vec![(Code::GeometryProfile, i, why)];
    }
    if area(prism) <= 0.0 {
        let why = "the profile runs clockwise, or encloses nothing";
        return vec![(Code::GeometryProfile, 0, why.to_owned())];
    }
    Vec::new()
}

/// Everything wrong with a mark's loops: an outline, then holes that lie inside it and
/// outside each other. Each fault has the loop and the corner it is at.
pub(crate) fn check_loops(
    loops: &[Vec<Corner>],
    tolerance: i64,
) -> Vec<(Code, usize, usize, String)> {
    let filled: Vec<Prism> = (loops.iter())
        .map(|l| Prism {
            depth: 1,
            profile: l.clone(),
        })
        .collect();
    let mut faults = Vec::new();
    for (i, one) in filled.iter().enumerate() {
        faults.extend(
            (check(one, tolerance).into_iter()).map(|(code, corner, why)| (code, i, corner, why)),
        );
    }
    if !faults.is_empty() {
        return faults;
    }
    let sides: Vec<Vec<Side>> = filled.iter().map(sides).collect();
    let inside = |a: &Prism, b: &Prism| wall_distance(b, a.profile[0].at.map(|v| v as f64)) < 0.0;
    for (i, hole) in filled.iter().enumerate().skip(1) {
        let mut wrong = |why: String| faults.push((Code::GeometryProfile, i, 0, why));
        if !inside(hole, &filled[0]) {
            wrong("the hole isn't inside the outline, which is the first loop".to_owned());
            continue;
        }
        for (j, other) in filled.iter().enumerate().take(i) {
            if !apart(&sides[i], &sides[j], tolerance as f64) {
                wrong(format!("it meets loop {j}"));
            } else if j > 0 && (inside(hole, other) || inside(other, hole)) {
                wrong(format!("of it and loop {j}, one lies inside the other"));
            }
        }
    }
    faults
}

/// Whether no side of one loop meets a side of another.
fn apart(a: &[Side], b: &[Side], tolerance: f64) -> bool {
    a.iter().all(|a| {
        let near = |b: &&Side| (0..2).all(|i| a.low[i] <= b.high[i] && b.low[i] <= a.high[i]);
        !b.iter()
            .filter(near)
            .any(|b| match (a.from.arc, b.from.arc) {
                (None, None) => lines_meet(a, b),
                _ => arcs_meet(a, b, &[], tolerance),
            })
    })
}

/// The area the profile encloses, positive when it runs counter-clockwise.
fn area(prism: &Prism) -> f64 {
    let base = prism.profile[0].at;
    let at = |c: &Corner| [0, 1].map(|i| i128::from(c.at[i]) - i128::from(base[i]));
    let mut doubled = 0i128;
    let mut bulges = 0.0;
    for (corner, next) in edges(prism) {
        let (a, b) = (at(&corner), at(&next));
        doubled += a[0] * b[1] - a[1] * b[0];
        if let Some(arc) = corner.arc {
            let r = arc_radius(&arc, corner.at, next.at);
            let sweep = arc_sweep(&arc, corner.at, next.at);
            bulges += r * r * (sweep - sweep.sin()) / 2.0;
        }
    }
    doubled as f64 / 2.0 + bulges
}

/// An edge ready to compare: relative to the profile's first corner, in nm.
struct Side {
    index: usize,
    from: Corner,
    to: Corner,
    low: [f64; 2],
    high: [f64; 2],
}

/// The edges of `prism`'s profile with the boxes they lie in.
fn sides(prism: &Prism) -> Vec<Side> {
    edges(prism)
        .enumerate()
        .map(|(index, (from, to))| {
            let (mut low, mut high) = ([0.0; 2], [0.0; 2]);
            for i in 0..2 {
                let (a, b) = (from.at[i] as f64, to.at[i] as f64);
                (low[i], high[i]) = (a.min(b), a.max(b));
                if let Some(arc) = from.arc {
                    // The whole circle: more than the arc, so nothing is missed.
                    let r = arc_radius(&arc, from.at, to.at);
                    low[i] = low[i].min(arc.centre[i] as f64 - r);
                    high[i] = high[i].max(arc.centre[i] as f64 + r);
                }
            }
            Side {
                index,
                from,
                to,
                low,
                high,
            }
        })
        .collect()
}

/// Two edges that meet elsewhere than at the corner they share, if any do.
fn crossing(prism: &Prism, tolerance: f64) -> Option<(usize, usize)> {
    let count = prism.profile.len();
    let mut sides = sides(prism);
    sides.sort_by(|a, b| a.low[0].total_cmp(&b.low[0]));
    // Only edges whose spans in X overlap are compared.
    let mut open: Vec<&Side> = Vec::new();
    for side in &sides {
        open.retain(|other| other.high[0] >= side.low[0]);
        for other in &open {
            if other.low[1] > side.high[1] || side.low[1] > other.high[1] {
                continue;
            }
            let (a, b) = if other.index < side.index {
                (*other, side)
            } else {
                (side, *other)
            };
            if meet(a, b, count, tolerance) {
                return Some((a.index, b.index));
            }
        }
        open.push(side);
    }
    None
}

/// Whether sides `a` and `b` (`a` earlier) meet anywhere but at a corner they share.
fn meet(a: &Side, b: &Side, count: usize, tolerance: f64) -> bool {
    let mut shared = Vec::new();
    if a.index + 1 == b.index {
        shared.push(b.from.at);
    }
    if (b.index + 1) % count == a.index {
        shared.push(a.from.at);
    }
    match (a.from.arc, b.from.arc) {
        (None, None) => match shared[..] {
            [] => lines_meet(a, b),
            // Neighbours meet only at their corner, unless the second folds back.
            [corner] => folds_back(a, b, corner),
            // Two straight edges between the same two corners.
            _ => true,
        },
        _ => arcs_meet(a, b, &shared, tolerance),
    }
}

fn cross(o: [i64; 2], a: [i64; 2], b: [i64; 2]) -> i128 {
    let v = |p: [i64; 2], i: usize| i128::from(p[i]) - i128::from(o[i]);
    v(a, 0) * v(b, 1) - v(a, 1) * v(b, 0)
}

fn lines_meet(a: &Side, b: &Side) -> bool {
    let (p, q, r, s) = (a.from.at, a.to.at, b.from.at, b.to.at);
    let on = |o: [i64; 2], e: [i64; 2], p: [i64; 2]| {
        cross(o, e, p) == 0 && (0..2).all(|i| p[i] >= o[i].min(e[i]) && p[i] <= o[i].max(e[i]))
    };
    let side = |o, e, p| cross(o, e, p).signum();
    (side(p, q, r) * side(p, q, s) < 0 && side(r, s, p) * side(r, s, q) < 0)
        || on(p, q, r)
        || on(p, q, s)
        || on(r, s, p)
        || on(r, s, q)
}

fn folds_back(a: &Side, b: &Side, corner: [i64; 2]) -> bool {
    let other = |s: &Side| {
        if s.from.at == corner {
            s.to.at
        } else {
            s.from.at
        }
    };
    let (p, q) = (other(a), other(b));
    let along = (0..2).map(|i| {
        (i128::from(p[i]) - i128::from(corner[i])) * (i128::from(q[i]) - i128::from(corner[i]))
    });
    cross(corner, p, q) == 0 && along.sum::<i128>() > 0
}

/// Whether two sides, at least one an arc, meet other than at the `shared` corners.
fn arcs_meet(a: &Side, b: &Side, shared: &[[i64; 2]], tolerance: f64) -> bool {
    // Close to the first corner, so the numbers stay small.
    let base = a.from.at;
    let local = |p: [i64; 2]| [0, 1].map(|i| (p[i] - base[i]) as f64);
    let curve = |s: &Side| match s.from.arc {
        None => Curve::Line(local(s.from.at), local(s.to.at)),
        Some(arc) => {
            let centre = local(arc.centre);
            let start = local(s.from.at);
            Curve::Arc {
                centre,
                radius: arc_radius(&arc, s.from.at, s.to.at),
                start: (start[1] - centre[1]).atan2(start[0] - centre[0]),
                sweep: arc_sweep(&arc, s.from.at, s.to.at),
            }
        }
    };
    let (ca, cb) = (curve(a), curve(b));
    let bend = ca.bend() + cb.bend();
    let shared: Vec<[f64; 2]> = shared.iter().map(|p| local(*p)).collect();
    if let (
        Curve::Arc {
            centre: p,
            radius: r,
            ..
        },
        Curve::Arc {
            centre: q,
            radius: s,
            ..
        },
    ) = (&ca, &cb)
        && p == q
        && (r - s).abs() <= tolerance
    {
        // Two arcs of one circle: they overlap when one's middle is on the other.
        return cb.holds(ca.middle()) || ca.holds(cb.middle());
    }
    ca.crossings(&cb).into_iter().flatten().any(|at| {
        let near = |c: &[f64; 2]| {
            // How deep the two can cross between the corner and here.
            let chord = (at[0] - c[0]).powi(2) + (at[1] - c[1]).powi(2);
            chord.sqrt() <= tolerance || chord * bend / 8.0 <= tolerance
        };
        ca.holds(at) && cb.holds(at) && !shared.iter().any(near)
    })
}

enum Curve {
    Line([f64; 2], [f64; 2]),
    Arc {
        centre: [f64; 2],
        radius: f64,
        start: f64,
        sweep: f64,
    },
}

impl Curve {
    fn bend(&self) -> f64 {
        match self {
            Curve::Line(..) => 0.0,
            Curve::Arc { radius, .. } => 1.0 / radius,
        }
    }

    fn middle(&self) -> [f64; 2] {
        match self {
            Curve::Line(a, b) => [0, 1].map(|i| (a[i] + b[i]) / 2.0),
            Curve::Arc {
                centre,
                radius,
                start,
                sweep,
            } => {
                let (s, c) = (start + sweep / 2.0).sin_cos();
                [centre[0] + radius * c, centre[1] + radius * s]
            }
        }
    }

    /// Whether a point on its line or circle is within its ends.
    fn holds(&self, p: [f64; 2]) -> bool {
        match self {
            Curve::Line(a, b) => {
                let d = [b[0] - a[0], b[1] - a[1]];
                let t = (p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1];
                (0.0..=d[0] * d[0] + d[1] * d[1]).contains(&t)
            }
            Curve::Arc {
                centre,
                start,
                sweep,
                ..
            } => {
                let turn = (p[1] - centre[1]).atan2(p[0] - centre[0]) - start;
                let turn = if *sweep < 0.0 { -turn } else { turn };
                turn.rem_euclid(std::f64::consts::TAU) <= sweep.abs()
            }
        }
    }

    /// Where the whole line or circle meets the other's.
    fn crossings(&self, other: &Curve) -> [Option<[f64; 2]>; 2] {
        match (self, other) {
            (Curve::Line(..), Curve::Line(..)) => [None, None],
            (Curve::Arc { .. }, Curve::Line(..)) => other.crossings(self),
            (Curve::Line(a, b), Curve::Arc { centre, radius, .. }) => {
                let d = [b[0] - a[0], b[1] - a[1]];
                let length = d[0].hypot(d[1]);
                let u = [d[0] / length, d[1] / length];
                let to = [centre[0] - a[0], centre[1] - a[1]];
                let along = to[0] * u[0] + to[1] * u[1];
                let off = to[0] * u[1] - to[1] * u[0];
                let half = radius * radius - off * off;
                if half < 0.0 {
                    return [None, None];
                }
                let at = |t: f64| Some([a[0] + t * u[0], a[1] + t * u[1]]);
                [at(along - half.sqrt()), at(along + half.sqrt())]
            }
            (
                Curve::Arc {
                    centre: p,
                    radius: r,
                    ..
                },
                Curve::Arc {
                    centre: q,
                    radius: s,
                    ..
                },
            ) => {
                let d = [q[0] - p[0], q[1] - p[1]];
                let length = d[0].hypot(d[1]);
                if length == 0.0 {
                    return [None, None];
                }
                let along = (length * length + r * r - s * s) / (2.0 * length);
                let half = r * r - along * along;
                if half < 0.0 {
                    return [None, None];
                }
                let u = [d[0] / length, d[1] / length];
                let h = half.sqrt();
                let foot = [p[0] + along * u[0], p[1] + along * u[1]];
                [
                    Some([foot[0] - h * u[1], foot[1] + h * u[0]]),
                    Some([foot[0] + h * u[1], foot[1] - h * u[0]]),
                ]
            }
        }
    }
}
