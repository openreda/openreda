//! Exact measurements of the solids REDA can measure analytically: prisms, cylinders and
//! proven `brep`s, which [`crate::brep`] measures. Extents come from the
//! profile's corners, its arcs' own extremes and the circle's radius, never from a mesh.

use crate::brep;
use crate::geometry::{Arc, Corner, Cylinder, Prism, Shape};
use crate::rigid::Rigid;

/// A box in whole nm around something. Each side is the exact value when `exact`, else
/// rounded outwards, so the thing is inside it either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub min: [i64; 3],
    pub max: [i64; 3],
    /// Whether every side is the exact extent. A `brep` is written in binary64 mm, so a
    /// side of one is exact when it is within a thousandth of a whole nm.
    pub exact: bool,
}

impl Bounds {
    pub fn union(self, other: Bounds) -> Bounds {
        Bounds {
            min: std::array::from_fn(|i| self.min[i].min(other.min[i])),
            max: std::array::from_fn(|i| self.max[i].max(other.max[i])),
            exact: self.exact && other.exact,
        }
    }

    /// Its sizes along X, Y and Z.
    pub fn size(&self) -> [i64; 3] {
        std::array::from_fn(|i| self.max[i].saturating_sub(self.min[i]))
    }
}

/// How far something reaches one way: exactly, or to within the rounding of the binary64.
#[derive(Clone, Copy, Debug)]
struct Reach {
    value: f64,
    exact: Option<i64>,
}

impl Reach {
    fn whole(value: i64) -> Reach {
        Reach {
            value: value as f64,
            exact: Some(value),
        }
    }

    fn max(self, other: Reach) -> Reach {
        match (self.exact, other.exact) {
            (Some(a), Some(b)) => Reach::whole(a.max(b)),
            _ if self.value > other.value => self,
            _ if other.value > self.value => other,
            // As far as each other: the exact one says so exactly.
            _ => {
                if self.exact.is_some() {
                    self
                } else {
                    other
                }
            }
        }
    }
}

/// The box around `shape` placed by `at`; `None` for a solid that can't be measured.
/// `proven` is what a `brep` was proved to be.
pub(crate) fn bounds(shape: &Shape, proven: Option<&brep::Solid>, at: &Rigid) -> Option<Bounds> {
    let mut out = Bounds {
        min: [0; 3],
        max: [0; 3],
        exact: true,
    };
    for axis in 0..3 {
        for up in [false, true] {
            let sign = if up { 1 } else { -1 };
            let side = match &at.exact {
                Some((rotation, translation)) => {
                    let direction = rotation[axis].map(|v| v * sign);
                    let reach = reach_along_axis(shape, proven, direction)?;
                    let moved = translation[axis] * sign;
                    match reach.exact {
                        Some(v) => Ok(v.saturating_add(moved)),
                        None => Err(reach.value + moved as f64),
                    }
                }
                None => {
                    let direction = at.rotation[axis].map(|v| v * sign as f64);
                    let moved = at.translation[axis] * sign as f64;
                    Err(reach_along(shape, proven, direction)? + moved)
                }
            };
            let side = match side {
                Ok(exact) => exact,
                Err(value) => {
                    out.exact = false;
                    // Every term was rounded to at most one part in 2^53, a few times over.
                    let magnitude = value.abs() + size(shape, proven) + at.translation[axis].abs();
                    (value + magnitude * 2f64.powi(-47)).ceil() as i64
                }
            };
            match up {
                true => out.max[axis] = side,
                false => out.min[axis] = -side,
            }
        }
    }
    Some(out)
}

/// A length no smaller than any coordinate of `shape`.
fn size(shape: &Shape, proven: Option<&brep::Solid>) -> f64 {
    match shape {
        Shape::Brep(_) | Shape::RoundSweep(_) | Shape::TraceExtrusion(_) => {
            proven.map_or(0.0, brep::Solid::furthest)
        }
        Shape::Cylinder(c) => (c.radius + c.depth) as f64,
        Shape::Prism(p) => {
            let furthest = |c: &Corner| {
                let arc = c.arc.map_or(0.0, |a| {
                    let [x, y] = a.centre.map(|v| v.abs() as f64);
                    2.0 * (x + y)
                });
                c.at.iter().map(|v| 2.0 * v.abs() as f64).sum::<f64>() + arc
            };
            p.depth as f64 + p.profile.iter().map(furthest).fold(0.0, f64::max)
        }
        _ => 0.0,
    }
}

/// How far `shape` reaches from its origin along `direction`, one of ±X, ±Y and ±Z.
fn reach_along_axis(
    shape: &Shape,
    proven: Option<&brep::Solid>,
    direction: [i64; 3],
) -> Option<Reach> {
    let [dx, dy, dz] = direction;
    let along_z = |depth: i64| Reach::whole(if dz > 0 { depth } else { 0 });
    match shape {
        Shape::Cylinder(c) if dz != 0 => Some(along_z(c.depth)),
        Shape::Cylinder(c) => Some(Reach::whole(c.radius)),
        Shape::Prism(p) if dz != 0 => Some(along_z(p.depth)),
        Shape::Prism(p) => {
            let along = |v: [i64; 2]| v[0] * dx + v[1] * dy;
            let mut reach: Option<Reach> = None;
            for (corner, next) in edges(p) {
                let mut here = Reach::whole(along(corner.at));
                if let Some(arc) = corner.arc
                    && sweeps_past(corner.at, next.at, &arc, [i128::from(dx), i128::from(dy)])
                {
                    let radius = radius(&arc, corner.at, next.at);
                    let centre = along(arc.centre);
                    here = here.max(match radius.exact {
                        Some(r) => Reach::whole(centre + r),
                        None => Reach {
                            value: centre as f64 + radius.value,
                            exact: None,
                        },
                    });
                }
                reach = Some(reach.map_or(here, |r| r.max(here)));
            }
            reach
        }
        Shape::Brep(_) | Shape::RoundSweep(_) | Shape::TraceExtrusion(_) => {
            let (value, exact) = proven?.reach_whole(direction.map(|v| v as f64));
            Some(Reach { value, exact })
        }
        _ => None,
    }
}

/// How far `shape` reaches from its origin along any unit `direction`.
fn reach_along(shape: &Shape, proven: Option<&brep::Solid>, direction: [f64; 3]) -> Option<f64> {
    let [dx, dy, dz] = direction;
    match shape {
        Shape::Cylinder(c) => Some(c.radius as f64 * dx.hypot(dy) + (dz * c.depth as f64).max(0.0)),
        Shape::Prism(p) => {
            let along = |v: [i64; 2]| v[0] as f64 * dx + v[1] as f64 * dy;
            let mut reach = f64::NEG_INFINITY;
            for (corner, next) in edges(p) {
                reach = reach.max(along(corner.at));
                if let Some(arc) = corner.arc
                    && sweeps_past_f64(corner.at, next.at, &arc, [dx, dy])
                {
                    let radius = radius(&arc, corner.at, next.at).value;
                    reach = reach.max(along(arc.centre) + radius * dx.hypot(dy));
                }
            }
            Some(reach + (dz * p.depth as f64).max(0.0))
        }
        Shape::Brep(_) | Shape::RoundSweep(_) | Shape::TraceExtrusion(_) => {
            Some(proven?.reach(direction))
        }
        _ => None,
    }
}

/// A profile's edges: each corner and the one after it, the last closing to the first.
pub fn edges(p: &Prism) -> impl Iterator<Item = (Corner, Corner)> + '_ {
    let next = p.profile.iter().cycle().skip(1);
    p.profile.iter().copied().zip(next.copied())
}

/// The arc's radius: the mean of its two ends', which are the same but for rounding to
/// whole nm. Each end is then off the arc by half of what they differ.
fn radius(arc: &Arc, start: [i64; 2], end: [i64; 2]) -> Reach {
    let [a, b] = [start, end].map(|p| square(from(arc.centre, p)));
    let root = whole_root(a);
    Reach {
        value: ((a as f64).sqrt() + (b as f64).sqrt()) / 2.0,
        exact: root.filter(|_| a == b),
    }
}

/// The arc's radius in nm, as drawn and measured.
pub fn arc_radius(arc: &Arc, start: [i64; 2], end: [i64; 2]) -> f64 {
    radius(arc, start, end).value
}

/// The volume of `shape` in nm³; `None` for a solid that can't be measured.
pub(crate) fn volume(shape: &Shape, proven: Option<&brep::Solid>) -> Option<f64> {
    match shape {
        Shape::Cylinder(c) => {
            Some(std::f64::consts::PI * (c.radius as f64).powi(2) * c.depth as f64)
        }
        Shape::Prism(p) => {
            // From the first corner, so a profile far from the origin keeps its digits.
            let first = p.profile.first()?.at;
            let twice: f64 = edges(p)
                .map(|(corner, next)| {
                    let [a, b] = [corner.at, next.at].map(|c| from(first, c).map(|v| v as f64));
                    let chord = a[0] * b[1] - a[1] * b[0];
                    chord
                        + corner.arc.map_or(0.0, |arc| {
                            let sweep = arc_sweep(&arc, corner.at, next.at);
                            let radius = arc_radius(&arc, corner.at, next.at);
                            radius * radius * (sweep - sweep.sin())
                        })
                })
                .sum();
            Some(twice / 2.0 * p.depth as f64)
        }
        Shape::Brep(_) | Shape::RoundSweep(_) | Shape::TraceExtrusion(_) => Some(proven?.volume()),
        _ => None,
    }
}

/// How far apart the distances of an arc's two ends from its centre are, in nm.
pub fn radius_mismatch(arc: &Arc, start: [i64; 2], end: [i64; 2]) -> f64 {
    let [a, b] = [start, end].map(|p| square(from(arc.centre, p)));
    // As a difference of squares over a sum, so close radii keep their digits.
    let sum = (a as f64).sqrt() + (b as f64).sqrt();
    if sum == 0.0 {
        0.0
    } else {
        (a - b).unsigned_abs() as f64 / sum
    }
}

/// How far the arcs of `p` are off their corners at most, in nm: half of what the two radii
/// of one differ.
pub(crate) fn arc_miss(p: &Prism) -> f64 {
    edges(p)
        .filter_map(|(corner, next)| Some(radius_mismatch(&corner.arc?, corner.at, next.at) / 2.0))
        .fold(0.0, f64::max)
}

fn from(centre: [i64; 2], p: [i64; 2]) -> [i128; 2] {
    [0, 1].map(|i| i128::from(p[i]) - i128::from(centre[i]))
}

fn square(v: [i128; 2]) -> i128 {
    v[0] * v[0] + v[1] * v[1]
}

/// The square root of `n` when it is whole.
fn whole_root(n: i128) -> Option<i64> {
    let guess = (n as f64).sqrt() as i128;
    ((guess - 1).max(0)..=guess + 1)
        .find(|r| r * r == n)
        .map(|r| r as i64)
}

/// Whether the arc from `start` to `end` passes the point furthest along `direction`.
fn sweeps_past(start: [i64; 2], end: [i64; 2], arc: &Arc, direction: [i128; 2]) -> bool {
    let (mut a, mut b) = (from(arc.centre, start), from(arc.centre, end));
    if !arc.counter_clockwise {
        std::mem::swap(&mut a, &mut b);
    }
    // Where a vector is on the turn from `a`: which half, then its side of another there.
    let cross = |u: [i128; 2], v: [i128; 2]| u[0] * v[1] - u[1] * v[0];
    let second_half = |v: [i128; 2]| {
        let c = cross(a, v);
        c < 0 || (c == 0 && a[0] * v[0] + a[1] * v[1] < 0)
    };
    match (second_half(direction), second_half(b)) {
        (false, true) => true,
        (true, false) => false,
        _ => cross(direction, b) >= 0,
    }
}

/// [`sweeps_past`] for any direction. At the very ends of the arc either answer is right,
/// since the ends are measured too.
fn sweeps_past_f64(start: [i64; 2], end: [i64; 2], arc: &Arc, direction: [f64; 2]) -> bool {
    let sweep = arc_sweep(arc, start, end);
    let a = from(arc.centre, start).map(|v| v as f64);
    let turned = direction[1].atan2(direction[0]) - a[1].atan2(a[0]);
    let turned = if arc.counter_clockwise {
        turned
    } else {
        -turned
    };
    turned.rem_euclid(std::f64::consts::TAU) <= sweep.abs()
}

/// The arc's signed turn in radians, counter-clockwise positive, over zero and under one
/// revolution either way.
pub fn arc_sweep(arc: &Arc, start: [i64; 2], end: [i64; 2]) -> f64 {
    let [a, b] = [start, end].map(|p| from(arc.centre, p).map(|v| v as f64));
    let turn = b[1].atan2(b[0]) - a[1].atan2(a[0]);
    let turn = if arc.counter_clockwise { turn } else { -turn };
    let turn = turn.rem_euclid(std::f64::consts::TAU);
    if arc.counter_clockwise { turn } else { -turn }
}

/// How far `point` (nm, in the solid's coordinates) is from the solid's surface; `None`
/// for a solid that can't be measured.
pub(crate) fn distance_to_surface(
    shape: &Shape,
    proven: Option<&brep::Solid>,
    point: [f64; 3],
) -> Option<f64> {
    let [x, y, z] = point;
    // How far outside the wall (negative inside), and outside the depth.
    let (wall, depth) = match shape {
        Shape::Cylinder(Cylinder { radius, depth }) => (x.hypot(y) - *radius as f64, *depth as f64),
        Shape::Prism(p) => (wall_distance(p, [x, y]), p.depth as f64),
        Shape::Brep(_) | Shape::RoundSweep(_) | Shape::TraceExtrusion(_) => {
            return Some(proven?.distance(point));
        }
        _ => return None,
    };
    let cap = (-z).max(z - depth);
    Some(match (wall > 0.0, cap > 0.0) {
        (true, true) => wall.hypot(cap),
        (true, false) => wall,
        (false, true) => cap,
        (false, false) => wall.max(cap).abs(),
    })
}

/// How far `at` is from the profile's edge: positive outside, negative inside.
pub(crate) fn wall_distance(p: &Prism, at: [f64; 2]) -> f64 {
    let mut nearest = f64::INFINITY;
    let mut winding = 0.0;
    let turn = |a: [f64; 2], b: [f64; 2]| {
        let (u, v) = ([a[0] - at[0], a[1] - at[1]], [b[0] - at[0], b[1] - at[1]]);
        (u[0] * v[1] - u[1] * v[0]).atan2(u[0] * v[0] + u[1] * v[1])
    };
    for (corner, next) in edges(p) {
        let (a, b) = (corner.at.map(|v| v as f64), next.at.map(|v| v as f64));
        let Some(arc) = corner.arc else {
            let d = [b[0] - a[0], b[1] - a[1]];
            let length = d[0] * d[0] + d[1] * d[1];
            let t = ((at[0] - a[0]) * d[0] + (at[1] - a[1]) * d[1]) / length;
            let t = t.clamp(0.0, 1.0);
            nearest = nearest.min((at[0] - a[0] - t * d[0]).hypot(at[1] - a[1] - t * d[1]));
            winding += turn(a, b);
            continue;
        };
        let centre = arc.centre.map(|v| v as f64);
        let radius = arc_radius(&arc, corner.at, next.at);
        let out = [at[0] - centre[0], at[1] - centre[1]];
        nearest = nearest.min((at[0] - a[0]).hypot(at[1] - a[1]));
        if out == [0.0; 2] || sweeps_past_f64(corner.at, next.at, &arc, out) {
            nearest = nearest.min((out[0].hypot(out[1]) - radius).abs());
        }
        // The turn about the point, through chords; a point nearer the arc than a chord
        // strays is within a hair of the edge, which `nearest` says.
        let sweep = arc_sweep(&arc, corner.at, next.at);
        let start = (a[1] - centre[1]).atan2(a[0] - centre[0]);
        let mut last = a;
        for i in 1..=CHORDS {
            let here = match i {
                CHORDS => b,
                _ => {
                    let (s, c) = (start + sweep * i as f64 / CHORDS as f64).sin_cos();
                    [centre[0] + radius * c, centre[1] + radius * s]
                }
            };
            winding += turn(last, here);
            last = here;
        }
    }
    if winding.abs() > std::f64::consts::PI {
        -nearest
    } else {
        nearest
    }
}

/// How many chords stand for an arc when the winding about a point is counted.
const CHORDS: usize = 64;
