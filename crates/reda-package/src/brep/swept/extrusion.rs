//! A trimmed surface pushed along a vector: the surface itself, a copy of it moved, and a
//! wall from every trim. A trim is a curve of the surface's parameters; seen in space it
//! is the surface's polynomial of the trim's, which is worked out in full, never fitted.

use reda_model::Uuid;

use super::{Draft, Explicit, MM, Uses, basis, bezier, line, point, real};
use crate::brep::Flaw;
use crate::brep::curve::{V, add, distance, length, sub, times, unit};
use crate::brep::free::spline::{Axis, DEGREE, Pole, bernstein};
use crate::geometry::{
    Basis, CadCurve, CadSurface, Conic, Curve, Frame, Point, Span, SplineAxis, Surface,
    TraceExtrusion,
};
use crate::issue::Code;
use crate::rigid::{Rigid, cross, dot};

type Uv = [f64; 2];

fn unproven(at: impl Into<String>, why: &str) -> Flaw {
    Flaw::new(Code::GeometryUnproven, at.into(), why)
}

pub(super) fn explicit(
    id: Uuid,
    e: &TraceExtrusion,
    on: &Surface,
    tolerance: f64,
) -> Result<Explicit, Flaw> {
    let on = Support::of(on)?;
    let push = times(e.vector.f64(), MM);
    let long = length(push);
    let way = unit(push).ok_or_else(|| {
        let why = "the vector has no length";
        Flaw::new(Code::GeometryDimension, "/vector".into(), why)
    })?;
    let mut loops = Vec::new();
    for (l, spans) in e.loops.iter().enumerate() {
        let mut list = Vec::new();
        for (s, span) in spans.iter().enumerate() {
            let at = format!("/loops/{l}/{s}");
            for trim in trims(span, on.scale()).map_err(|why| unproven(at.clone(), why))? {
                for piece in on.cut(trim) {
                    list.push((at.clone(), piece));
                }
            }
        }
        let Some((_, first)) = list.first() else {
            let why = "a loop needs a trim";
            return Err(Flaw::new(
                Code::GeometryTopology,
                format!("/loops/{l}"),
                why,
            ));
        };
        let first = first.at(0.0);
        for i in 0..list.len() {
            let next = list.get(i + 1).map_or(first, |(_, n)| n.at(0.0));
            let gap = distance(on.point(list[i].1.at(1.0)), on.point(next));
            if gap / MM > tolerance {
                let why = "the next trim doesn't start where this one ends";
                return Err(Flaw::new(Code::GeometryEdge, list[i].0.clone(), why));
            }
        }
        // The outside runs counter-clockwise in the parameters, a hole the other way.
        if (area(&list) > 0.0) != (l == 0) {
            list.reverse();
            for (_, trim) in &mut list {
                *trim = trim.reversed();
            }
        }
        loops.push(list);
    }
    let Some((_, first)) = loops.first().and_then(|l| l.first()) else {
        let why = "there is no outside loop";
        return Err(Flaw::new(Code::GeometryTopology, "/loops".into(), why));
    };
    let facing = unit(on.normal(first.at(0.5))).map_or(0.0, |n| dot(n, way));
    if facing.abs() < 1e-6 {
        let why = "the vector runs along the surface";
        return Err(match &on {
            Support::Plane(_) => Flaw::new(Code::GeometryDimension, "/vector".into(), why),
            _ => unproven("/vector", why),
        });
    }
    let up: i8 = if facing > 0.0 { 1 } else { -1 };
    let mut draft = Draft::new(id);
    let mut exact = match &on {
        Support::Spline { poles, .. } => poles.iter().all(|row| are_decimal(row)),
        _ => true,
    };
    let mut lids: [Vec<Uses>; 2] = [Vec::new(), Vec::new()];
    let mut walls = Vec::new();
    for list in &loops {
        let feet: Vec<V> = list.iter().map(|(_, t)| on.point(t.at(0.0))).collect();
        let corners: Vec<[i64; 2]> = (feet.iter())
            .map(|p| {
                exact &= is_decimal(p) && is_decimal(&add(*p, push));
                [draft.vertex(*p), draft.vertex(add(*p, push))]
            })
            .collect();
        let sides: Vec<i64> = (feet.iter().zip(&corners))
            .map(|(p, ends)| draft.edge(*ends, line(*p, way), [0.0, long]))
            .collect();
        let mut both = [Vec::new(), Vec::new()];
        for (i, (at, trim)) in list.iter().enumerate() {
            let next = (i + 1) % list.len();
            let seen = on.lift(trim).map_err(|why| unproven(at.clone(), why))?;
            exact &= seen.exact;
            let (from, to) = match seen.forward {
                true => (i, next),
                false => (next, i),
            };
            let edges: Vec<i64> = [0, 1]
                .map(|k| {
                    let ends = [corners[from][k], corners[to][k]];
                    let curve = moved(&seen.curve, times(push, k as f64));
                    draft.edge(ends, curve, seen.interval)
                })
                .to_vec();
            let turned = if seen.forward { 1 } else { -1 };
            for k in 0..2 {
                both[k].push((edges[k] * turned, seen.trace.clone()));
            }
            let (surface, traces) = wall(&seen, way, long);
            let [below, above, start, end] = traces;
            let uses = vec![
                (edges[0], below),
                (sides[to], end),
                (-edges[1], above),
                (-sides[from], start),
            ];
            walls.push((up * turned as i8, surface, uses));
        }
        for (lid, uses) in lids.iter_mut().zip(both) {
            lid.push(uses);
        }
    }
    let [below, above] = lids;
    draft.face(-up, on.surface([0.0; 3]), below);
    draft.face(up, on.surface(push), above);
    for (sign, surface, uses) in walls {
        draft.face(sign, surface, vec![uses]);
    }
    Ok(Explicit {
        brep: draft.finish(),
        error: 0.0,
        exact,
    })
}

/// Whether every coordinate, in mm, is a decimal of a thousandth of a nm, to within the
/// rounding of the sums it was worked out by.
fn is_decimal(p: &V) -> bool {
    p.iter().all(|v| {
        let steps = v * 1e9;
        (steps - steps.round()).abs() <= 1e-15 * steps.abs().max(1e3)
    })
}

/// Twice the area the trims go round, seen in the parameters.
fn area(list: &[(String, Trim)]) -> f64 {
    let points: Vec<Uv> = (list.iter())
        .flat_map(|(_, t)| (0..16).map(|k| t.at(f64::from(k) / 16.0)))
        .collect();
    let next = points.iter().cycle().skip(1);
    points
        .iter()
        .zip(next)
        .map(|(a, b)| a[0] * b[1] - a[1] * b[0])
        .sum()
}

/// A wall pushed from an edge along `way`, with its traces of the edge below, the one
/// above, and its two sides.
fn wall(seen: &Lifted, way: V, long: f64) -> (CadSurface, [CadCurve<2>; 4]) {
    let [a, b] = seen.interval;
    if let CadCurve::Line { origin, direction } = &seen.curve {
        let along = direction.f64();
        if let Some(x) = unit(along) {
            let (step, lean) = (length(along), dot(way, x));
            if let Some(y) = unit(sub(way, times(x, lean))) {
                let rise = dot(way, y);
                let at = |t: f64, v: f64| [step * t + lean * v, rise * v];
                let plane = CadSurface::Plane(basis(origin.f64(), x, y, cross(x, y)));
                let traces = [
                    line([0.0; 2], [step, 0.0]),
                    line(at(0.0, long), [step, 0.0]),
                    line(at(a, 0.0), [lean, rise]),
                    line(at(b, 0.0), [lean, rise]),
                ];
                return (plane, traces);
            }
        }
    }
    if let CadCurve::Circle { basis: own, radius } = &seen.curve {
        let Basis(centre, x, y, _) = own;
        let (x, y) = (x.f64(), y.f64());
        let (lean, rise) = (dot(way, x), dot(way, y));
        let off = length(sub(way, add(times(x, lean), times(y, rise))));
        // Pushed within its own plane, an arc covers a piece of that, seen from the side
        // where the arc and the push turn counter-clockwise.
        if off <= 1e-12 {
            let middle = (a + b) / 2.0;
            let turned = -middle.sin() * rise - middle.cos() * lean;
            let up = if turned < 0.0 { -1.0 } else { 1.0 };
            let ring = |at: [f64; 2]| CadCurve::Circle {
                basis: Basis(point(at), point([1.0, 0.0]), point([0.0, up]), None),
                radius: radius.clone(),
            };
            let side = |t: f64| {
                let at = [t.cos(), up * t.sin()].map(|v| radius.f64() * v);
                line(at, [lean, up * rise])
            };
            let above = [lean * long, up * rise * long];
            let y = times(y, up);
            let plane = CadSurface::Plane(basis(centre.f64(), x, y, cross(x, y)));
            return (plane, [ring([0.0; 2]), ring(above), side(a), side(b)]);
        }
    }
    let surface = CadSurface::Extrusion {
        curve: seen.curve.clone(),
        direction: point(way),
    };
    let traces = [
        line([0.0, 0.0], [1.0, 0.0]),
        line([0.0, long], [1.0, 0.0]),
        line([a, 0.0], [0.0, 1.0]),
        line([b, 0.0], [0.0, 1.0]),
    ];
    (surface, traces)
}

fn shifted(p: &Point<3>, by: V) -> Point<3> {
    match by == [0.0; 3] {
        true => p.clone(),
        false => point(add(p.f64(), by)),
    }
}

fn moved(curve: &CadCurve<3>, by: V) -> CadCurve<3> {
    let mut curve = curve.clone();
    match &mut curve {
        CadCurve::Line { origin, .. } => *origin = shifted(origin, by),
        CadCurve::Spline(s) => {
            s.poles.iter_mut().for_each(|p| p.0 = shifted(&p.0, by));
        }
        CadCurve::Circle { basis, .. }
        | CadCurve::Parabola { basis, .. }
        | CadCurve::Ellipse { basis, .. }
        | CadCurve::Hyperbola { basis, .. } => basis.0 = shifted(&basis.0, by),
    }
    curve
}

// Trims.

/// One polynomial piece of a trim over 0 to 1, in the parameters the `brep` has.
#[derive(Clone, Debug)]
struct Trim(Vec<Pole<2>>);

fn mixed<const D: usize>(a: &Pole<D>, b: &Pole<D>, s: f64) -> Pole<D> {
    Pole {
        at: std::array::from_fn(|i| a.at[i] + (b.at[i] - a.at[i]) * s),
        weight: a.weight + (b.weight - a.weight) * s,
    }
}

impl Trim {
    /// Its point times its weight, and the weight.
    fn weighted(&self, s: f64) -> Pole<2> {
        let (values, _) = bernstein(self.0.len() - 1, s);
        let mut out = Pole {
            at: [0.0; 2],
            weight: 0.0,
        };
        for (p, b) in self.0.iter().zip(values) {
            out.at = [0, 1].map(|k| out.at[k] + p.at[k] * b);
            out.weight += p.weight * b;
        }
        out
    }

    fn at(&self, s: f64) -> Uv {
        let p = self.weighted(s);
        p.at.map(|v| v / p.weight)
    }

    fn reversed(&self) -> Trim {
        Trim(self.0.iter().rev().copied().collect())
    }

    /// The parts before and after `s`.
    fn split(&self, s: f64) -> [Trim; 2] {
        let mut row = self.0.clone();
        let (mut low, mut high) = (Vec::new(), Vec::new());
        while !row.is_empty() {
            low.push(row[0]);
            high.push(row[row.len() - 1]);
            row = row.windows(2).map(|w| mixed(&w[0], &w[1], s)).collect();
        }
        high.reverse();
        [Trim(low), Trim(high)]
    }

    /// The parameter it keeps all along, if it keeps one.
    fn fixed(&self) -> Option<usize> {
        let [from, to] = [self.at(0.0), self.at(1.0)];
        (0..2).find(|k| {
            let (at, long) = (from[*k], (to[1 - k] - from[1 - k]).abs());
            (self.0.iter()).all(|p| (p.at[*k] / p.weight - at).abs() <= 1e-14 * (long + at.abs()))
        })
    }

    /// Where it crosses from one side of `at` to the other in parameter `k`.
    fn crossings(&self, k: usize, at: f64) -> Vec<f64> {
        let off = |s: f64| {
            let p = self.weighted(s);
            p.at[k] - at * p.weight
        };
        let steps = 64;
        let mut out = Vec::new();
        for i in 0..steps {
            let [mut a, mut b] = [i, i + 1].map(|i| f64::from(i) / f64::from(steps));
            let (from, to) = (off(a), off(b));
            if from == 0.0 && i > 0 {
                out.push(a);
            }
            if from * to >= 0.0 {
                continue;
            }
            for _ in 0..60 {
                let m = (a + b) / 2.0;
                if off(m) * from > 0.0 {
                    a = m;
                } else {
                    b = m;
                }
            }
            out.push((a + b) / 2.0);
        }
        out.retain(|s| (1e-9..=1.0 - 1e-9).contains(s));
        out
    }
}

/// A trim as polynomial pieces, its parameters times `scale`.
fn trims(span: &Span, scale: Uv) -> Result<Vec<Trim>, &'static str> {
    let [from, to] = span.interval.f64();
    let pole = |p: Uv, weight: f64| Pole {
        at: [p[0] * scale[0] * weight, p[1] * scale[1] * weight],
        weight,
    };
    let mix = |o: Uv, x: Uv, y: Uv, a: f64, b: f64| [0, 1].map(|k| o[k] + x[k] * a + y[k] * b);
    match &span.uv {
        Curve::Line { origin, direction } => {
            let (o, d) = (origin.f64(), direction.f64());
            let at = |t: f64| pole(mix(o, d, [0.0; 2], t, 0.0), 1.0);
            Ok(vec![Trim(vec![at(from), at(to)])])
        }
        Curve::Conic { center, x, y, kind } => {
            let (o, x, y) = (center.f64(), x.f64(), y.f64());
            // The middle control point is where the ends' tangents meet.
            let arc = |a: f64, b: f64| {
                let (m, h) = ((a + b) / 2.0, (b - a) / 2.0);
                let (p, q, weight) = match kind {
                    Conic::Ellipse => ([a, m, b].map(f64::cos), [a, m, b].map(f64::sin), h.cos()),
                    Conic::Hyperbola => {
                        ([a, m, b].map(f64::cosh), [a, m, b].map(f64::sinh), h.cosh())
                    }
                    Conic::Parabola => ([a * a, a * b, b * b], [a, m, b], 1.0),
                };
                let ends = |i: usize| pole(mix(o, x, y, p[i], q[i]), 1.0);
                let top = match kind {
                    Conic::Parabola => mix(o, x, y, p[1], q[1]),
                    _ => mix(o, x, y, p[1] / weight, q[1] / weight),
                };
                Trim(vec![ends(0), pole(top, weight), ends(2)])
            };
            let widest = match kind {
                Conic::Ellipse => std::f64::consts::FRAC_PI_2,
                Conic::Hyperbola => 1.0,
                Conic::Parabola => f64::INFINITY,
            };
            let count = (((to - from) / widest - 1e-9).ceil() as usize).clamp(1, 1 << 10);
            let stop = |i: usize| match i == count {
                true => to,
                false => from + (to - from) * i as f64 / count as f64,
            };
            Ok((0..count).map(|i| arc(stop(i), stop(i + 1))).collect())
        }
        Curve::Spline { axis, poles } => {
            let on = Axis::new(axis.degree, axis.periodic, &axis.knots, poles.len())?;
            let ends = [on.knots[0], on.knots[on.knots.len() - 1]];
            if from < ends[0] - 1e-9 || to > ends[1] + 1e-9 {
                return Err("the interval leaves the trim's spline");
            }
            let list: Vec<Pole<2>> = (poles.iter())
                .map(|p| pole([p[0].f64(), p[1].f64()], p[2].f64()))
                .collect();
            if list.iter().any(|p| p.weight <= 0.0) {
                return Err("a weight must be above zero");
            }
            let mut out = Vec::new();
            for (i, w) in on.breaks.windows(2).enumerate() {
                let (low, high) = (from.max(w[0]), to.min(w[1]));
                if low >= high {
                    continue;
                }
                let share = |t: f64| (t - w[0]) / (w[1] - w[0]);
                let [_, rest] = Trim(on.piece(i, |k| list[k])).split(share(low));
                let [part, _] = rest.split((high - low) / (w[1] - low));
                out.push(part);
            }
            Ok(out)
        }
    }
}

// The surface.

/// A trim seen in space.
struct Lifted {
    curve: CadCurve<3>,
    interval: [f64; 2],
    trace: CadCurve<2>,
    /// Whether the curve runs the trim's way.
    forward: bool,
    exact: bool,
}

/// What a support is made of, in mm, with the parameters a `brep`'s surface has.
enum Support {
    Plane([V; 4]),
    /// About the last axis: where, how far and how the wall leans at a height.
    Round {
        axes: [V; 4],
        kind: Round,
    },
    Spline {
        axes: [Axis; 2],
        raw: [SplineAxis; 2],
        /// A row for each pole of the first axis.
        poles: Vec<Vec<Pole<3>>>,
    },
}

#[derive(Clone, Copy)]
enum Round {
    Cylinder(f64),
    /// The radius at the origin, and half the angle at the tip.
    Cone(f64, f64),
    Sphere(f64),
    Torus(f64, f64),
}

impl Round {
    /// The radius and the height at `v`.
    fn at(self, v: f64) -> [f64; 2] {
        match self {
            Round::Cylinder(r) => [r, v],
            Round::Cone(r, a) => [r + v * a.sin(), v * a.cos()],
            Round::Sphere(r) => [r * v.cos(), r * v.sin()],
            Round::Torus(major, minor) => [major + minor * v.cos(), minor * v.sin()],
        }
    }
}

impl Support {
    fn of(on: &Surface) -> Result<Support, Flaw> {
        let axes = |frame: &Frame| {
            let at = Rigid::of_frame(frame);
            let turned = |i: usize| at.apply_vector([0, 1, 2].map(|k| f64::from(u8::from(k == i))));
            [
                times(frame.origin.f64(), MM),
                turned(0),
                turned(1),
                turned(2),
            ]
        };
        let round = |frame: &Frame, kind: Round| Support::Round {
            axes: axes(frame),
            kind,
        };
        Ok(match on {
            Surface::Plane { frame } => Support::Plane(axes(frame)),
            Surface::Cylinder { frame, radius } => round(frame, Round::Cylinder(radius.f64() * MM)),
            Surface::Cone {
                frame,
                radius,
                slope,
            } => round(frame, Round::Cone(radius.f64() * MM, slope.f64().atan())),
            Surface::Sphere { frame, radius } => round(frame, Round::Sphere(radius.f64() * MM)),
            Surface::Torus {
                frame,
                major,
                minor,
            } => round(frame, Round::Torus(major.f64() * MM, minor.f64() * MM)),
            Surface::Spline { u, v, poles } => {
                let wrong = |why: &str| Flaw::new(Code::GeometryDimension, "/support".into(), why);
                let across = poles.first().map_or(0, Vec::len);
                if poles.iter().any(|row| row.len() != across) {
                    return Err(wrong("the support's rows of poles differ in length"));
                }
                let axis = |a: &SplineAxis, count| {
                    Axis::new(a.degree, a.periodic, &a.knots, count).map_err(wrong)
                };
                let axes = [axis(u, poles.len())?, axis(v, across)?];
                let rows = poles.iter().map(|row| {
                    let pole = |p: &Point<4>| {
                        let [x, y, z, weight] = p.f64();
                        Pole {
                            at: [x, y, z].map(|c| c * MM * weight),
                            weight,
                        }
                    };
                    row.iter().map(pole).collect()
                });
                let poles: Vec<Vec<Pole<3>>> = rows.collect();
                if poles.iter().flatten().any(|p| p.weight <= 0.0) {
                    return Err(wrong("a weight must be above zero"));
                }
                Support::Spline {
                    axes,
                    raw: [u.clone(), v.clone()],
                    poles,
                }
            }
            Surface::Extrusion { .. } | Surface::Revolution { .. } => {
                let why = "REDA can't yet push a trimmed extrusion or revolution";
                return Err(unproven("/support", why));
            }
        })
    }

    /// What the row's parameters are times to be the `brep`'s.
    fn scale(&self) -> Uv {
        match self {
            Support::Plane(_) => [MM, MM],
            Support::Round { kind, .. } => match kind {
                Round::Cylinder(_) => [1.0, MM],
                // Along the axis there, along the wall here.
                Round::Cone(_, a) => [1.0, MM / a.cos()],
                Round::Sphere(_) | Round::Torus(..) => [1.0, 1.0],
            },
            Support::Spline { .. } => [1.0, 1.0],
        }
    }

    /// Cuts a trim where the surface's own pieces meet.
    fn cut(&self, trim: Trim) -> Vec<Trim> {
        let Support::Spline { axes, .. } = self else {
            return vec![trim];
        };
        let mut stops: Vec<f64> = (axes.iter().enumerate())
            .flat_map(|(k, axis)| axis.knots.iter().map(move |t| (k, *t)))
            .flat_map(|(k, t)| trim.crossings(k, t))
            .collect();
        stops.sort_by(f64::total_cmp);
        stops.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
        let mut out = Vec::new();
        let (mut rest, mut from) = (trim, 0.0);
        for stop in stops {
            let [part, after] = rest.split((stop - from) / (1.0 - from));
            out.push(part);
            (rest, from) = (after, stop);
        }
        out.push(rest);
        out
    }

    fn point(&self, [u, v]: Uv) -> V {
        match self {
            Support::Plane([o, x, y, _]) => add(*o, add(times(*x, u), times(*y, v))),
            Support::Round { axes, kind } => {
                let ([o, .., z], [r, h]) = (axes, kind.at(v));
                add(*o, add(times(out(axes, u), r), times(*z, h)))
            }
            Support::Spline { axes, .. } => {
                let spans = [0, 1].map(|k| span_of(&axes[k], [u, v][k]));
                let p = tensor(
                    &self.net(spans),
                    self.shares(
                        spans,
                        &Pole {
                            at: [u, v],
                            weight: 1.0,
                        },
                    ),
                );
                p.at.map(|c| c / p.weight)
            }
        }
    }

    /// Square to the surface, by steps of a millionth.
    fn normal(&self, [u, v]: Uv) -> V {
        let step = match self {
            Support::Spline { axes, .. } => [0, 1].map(|k| {
                let knots = &axes[k].knots;
                1e-6 * (knots[knots.len() - 1] - knots[0])
            }),
            _ => [1e-6; 2],
        };
        let across = |k: usize| {
            let mut by = [0.0; 2];
            by[k] = step[k];
            let ahead = self.point([u + by[0], v + by[1]]);
            sub(ahead, self.point([u - by[0], v - by[1]]))
        };
        cross(across(0), across(1))
    }

    fn surface(&self, by: V) -> CadSurface {
        let place = |axes: &[V; 4]| basis(add(axes[0], by), axes[1], axes[2], axes[3]);
        match self {
            Support::Plane(axes) => CadSurface::Plane(place(axes)),
            Support::Round { axes, kind } => {
                let basis = place(axes);
                match *kind {
                    Round::Cylinder(r) => CadSurface::Cylinder {
                        basis,
                        radius: real(r),
                    },
                    Round::Cone(r, a) => CadSurface::Cone {
                        basis,
                        angle: real(a),
                        radius: real(r),
                    },
                    Round::Sphere(r) => CadSurface::Sphere {
                        basis,
                        radius: real(r),
                    },
                    Round::Torus(major, minor) => CadSurface::Torus {
                        basis,
                        major: real(major),
                        minor: real(minor),
                    },
                }
            }
            Support::Spline { raw, poles, .. } => {
                let pole = |p: &Pole<3>| {
                    let at = p.at.map(|c| c / p.weight);
                    (point(add(at, by)), real(p.weight))
                };
                CadSurface::Spline {
                    u: raw[0].clone(),
                    v: raw[1].clone(),
                    poles: (poles.iter())
                        .map(|row| row.iter().map(pole).collect())
                        .collect(),
                }
            }
        }
    }

    /// The control points of one piece of a spline surface.
    fn net(&self, [i, j]: [usize; 2]) -> Vec<Vec<Pole<3>>> {
        let Support::Spline { axes, poles, .. } = self else {
            return Vec::new();
        };
        let rows: Vec<Vec<Pole<3>>> = (poles.iter())
            .map(|row| axes[1].piece(j, |k| row[k]))
            .collect();
        let columns: Vec<Vec<Pole<3>>> = (0..=axes[1].degree)
            .map(|k| axes[0].piece(i, |r| rows[r][k]))
            .collect();
        (0..=axes[0].degree)
            .map(|r| columns.iter().map(|c| c[r]).collect())
            .collect()
    }

    /// How far a weighted place is through a piece either way, times its weight; and what
    /// is left to its end.
    fn shares(&self, spans: [usize; 2], p: &Pole<2>) -> [[f64; 2]; 2] {
        let Support::Spline { axes, .. } = self else {
            return [[0.0; 2]; 2];
        };
        [0, 1].map(|k| {
            let [a, b] = [0, 1].map(|e| axes[k].breaks[spans[k] + e]);
            let (at, w) = (p.at[k], p.weight);
            [(at - a * w) / (b - a), (b * w - at) / (b - a)]
        })
    }

    fn lift(&self, trim: &Trim) -> Result<Lifted, &'static str> {
        let own = |curve: CadCurve<3>, exact: bool| Lifted {
            curve,
            interval: [0.0, 1.0],
            trace: bezier(&trim.0),
            forward: true,
            exact,
        };
        match self {
            Support::Plane([o, x, y, _]) => {
                let place = |p: &Pole<2>| Pole {
                    at: [0, 1, 2].map(|i| o[i] * p.weight + x[i] * p.at[0] + y[i] * p.at[1]),
                    weight: p.weight,
                };
                let poles: Vec<Pole<3>> = trim.0.iter().map(place).collect();
                let exact = are_decimal(&poles);
                Ok(own(bezier(&poles), exact))
            }
            Support::Round { axes, kind } => {
                let fixed = trim.fixed().ok_or(
                    "REDA can push a trim of a round surface that runs along it or straight \
                     round it, and can't yet bound one that runs aslant",
                )?;
                round_trim(axes, *kind, trim, fixed)
            }
            Support::Spline { axes, .. } => {
                let middle = trim.at(0.5);
                let spans = [0, 1].map(|k| span_of(&axes[k], middle[k]));
                let net = self.net(spans);
                // A parameter that stays adds nothing to the degree.
                let fixed = trim.fixed();
                let rises = [0, 1].map(|k| if fixed == Some(k) { 0 } else { axes[k].degree });
                let degree = (trim.0.len() - 1) * (rises[0] + rises[1]);
                if degree > DEGREE {
                    return Err("the trim's curve in space has a degree above 25");
                }
                let nodes: Vec<f64> = (0..=degree)
                    .map(|i| {
                        let turn = std::f64::consts::PI * i as f64 / degree as f64;
                        (1.0 - turn.cos()) / 2.0
                    })
                    .collect();
                let values: Vec<Pole<3>> = (nodes.iter())
                    .map(|s| {
                        let mut p = trim.weighted(*s);
                        let mut extra = 1.0;
                        if let Some(k) = fixed {
                            // Its weight is that of the other parameter alone.
                            extra = p.weight.powi(axes[k].degree as i32);
                        }
                        if fixed.is_some() && p.weight <= 0.0 {
                            p.weight = f64::NAN;
                        }
                        let v = tensor(&net, self.shares(spans, &p));
                        Pole {
                            at: v.at.map(|c| c / extra),
                            weight: v.weight / extra,
                        }
                    })
                    .collect();
                let poles = through(&nodes, &values).ok_or("the trim has no length")?;
                if poles.iter().any(|p| p.weight.is_nan() || p.weight <= 0.0) {
                    return Err("a weight of the trim's curve in space isn't above zero");
                }
                let exact = are_decimal(&poles);
                Ok(own(bezier(&poles), exact))
            }
        }
    }
}

fn are_decimal(poles: &[Pole<3>]) -> bool {
    poles.iter().all(|p| {
        let w = p.weight * 1e9;
        is_decimal(&p.at.map(|c| c / p.weight)) && (w - w.round()).abs() <= 1e-6
    })
}

/// The piece `t` is on.
fn span_of(axis: &Axis, t: f64) -> usize {
    let last = axis.breaks.len() - 2;
    axis.breaks.partition_point(|b| *b <= t).clamp(1, last + 1) - 1
}

/// `list` at a place given by how far it is from both ends, which need not add to one.
fn blend<const D: usize>(list: &[Pole<D>], [on, back]: [f64; 2]) -> Pole<D> {
    let mut row = list.to_vec();
    while row.len() > 1 {
        row = (row.windows(2))
            .map(|w| Pole {
                at: std::array::from_fn(|i| w[0].at[i] * back + w[1].at[i] * on),
                weight: w[0].weight * back + w[1].weight * on,
            })
            .collect();
    }
    row[0]
}

fn tensor(net: &[Vec<Pole<3>>], shares: [[f64; 2]; 2]) -> Pole<3> {
    let column: Vec<Pole<3>> = net.iter().map(|row| blend(row, shares[1])).collect();
    blend(&column, shares[0])
}

/// The control points of the polynomial that has these values at these places.
fn through(nodes: &[f64], values: &[Pole<3>]) -> Option<Vec<Pole<3>>> {
    let n = nodes.len();
    let mut rows: Vec<(Vec<f64>, [f64; 4])> = (nodes.iter().zip(values))
        .map(|(s, v)| {
            let (basis, _) = bernstein(n - 1, *s);
            (basis[..n].to_vec(), [v.at[0], v.at[1], v.at[2], v.weight])
        })
        .collect();
    for c in 0..n {
        let best = (c..n).max_by(|a, b| rows[*a].0[c].abs().total_cmp(&rows[*b].0[c].abs()))?;
        rows.swap(c, best);
        let (row, right) = rows[c].clone();
        if row[c].is_nan() || row[c].abs() <= 1e-12 {
            return None;
        }
        for (r, other) in rows.iter_mut().enumerate() {
            let share = other.0[c] / row[c];
            if r == c || share == 0.0 {
                continue;
            }
            (c..n).for_each(|k| other.0[k] -= row[k] * share);
            (0..4).for_each(|k| other.1[k] -= right[k] * share);
        }
    }
    let solved = rows.iter().enumerate().map(|(i, (row, right))| Pole {
        at: [0, 1, 2].map(|k| right[k] / row[i]),
        weight: right[3] / row[i],
    });
    Some(solved.collect())
}

/// Straight out from the axis at the angle `u`.
fn out(axes: &[V; 4], u: f64) -> V {
    add(times(axes[1], u.cos()), times(axes[2], u.sin()))
}

/// A trim that keeps one parameter of a round surface: a circle, or its profile.
fn round_trim(
    axes: &[V; 4],
    kind: Round,
    trim: &Trim,
    fixed: usize,
) -> Result<Lifted, &'static str> {
    let ([a, b], [o, x, y, z]) = ([trim.at(0.0), trim.at(1.0)], *axes);
    if trim.0.len() != 2 {
        return Err("REDA can't yet push a curved trim of a round surface");
    }
    let (keeps, runs) = (a[fixed], [a[1 - fixed], b[1 - fixed]]);
    let (curve, trace) = if fixed == 1 {
        let [r, h] = kind.at(keeps);
        let circle = CadCurve::Circle {
            basis: basis(add(o, times(z, h)), x, y, z),
            radius: real(r),
        };
        if r <= 0.0 {
            return Err("the trim runs round the surface's tip");
        }
        (circle, line([0.0, keeps], [1.0, 0.0]))
    } else {
        let way = out(axes, keeps);
        let section = |at: V, r: f64| CadCurve::Circle {
            basis: basis(at, way, z, cross(way, z)),
            radius: real(r),
        };
        let curve = match kind {
            Round::Cylinder(r) => line(add(o, times(way, r)), z),
            Round::Cone(r, a) => {
                let along = add(times(way, a.sin()), times(z, a.cos()));
                line(add(o, times(way, r)), along)
            }
            Round::Sphere(r) => section(o, r),
            Round::Torus(major, minor) => section(add(o, times(way, major)), minor),
        };
        (curve, line([keeps, 0.0], [0.0, 1.0]))
    };
    let forward = runs[0] < runs[1];
    Ok(Lifted {
        curve,
        interval: match forward {
            true => runs,
            false => [runs[1], runs[0]],
        },
        trace,
        forward,
        exact: false,
    })
}
