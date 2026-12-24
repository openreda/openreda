//! A round bar or tube along a line, an arc or a helix. The first two are cylinders and
//! rings, exactly. A helix has no exact form in STEP: its tube is a spline whose sections
//! are true circles and whose middle line leaves the helix by a bounded fraction of a nm.

use std::f64::consts::{FRAC_1_SQRT_2, PI, TAU};

use reda_model::Uuid;

use super::{Draft, Explicit, MM, Uses, basis, line, point, real};
use crate::brep::Flaw;
use crate::brep::curve::{V, add, length, sub, times, unit};
use crate::geometry::{
    CadCurve, CadSurface, Conic, Curve, RoundSweep, Spline, SplineAxis, Surface,
};
use crate::issue::Code;
use crate::real::Real;
use crate::rigid::{Rigid, cross, dot};

/// The middle line, from its start to its end, in nm.
enum Path {
    Line {
        from: V,
        to: V,
    },
    /// `centre + x·cos t + y·sin t`, with `x` and `y` as long as the radius.
    Arc {
        centre: V,
        x: V,
        y: V,
        turn: [f64; 2],
    },
    /// The same, rising by `rise` for each radian.
    Helix {
        centre: V,
        x: V,
        y: V,
        rise: V,
        turn: [f64; 2],
    },
}

pub(super) fn explicit(
    id: Uuid,
    sweep: &RoundSweep,
    on: &Surface,
    tolerance: f64,
) -> Result<Explicit, Flaw> {
    let path = path(sweep, on)?;
    let radii = sweep.radii.map(|r| r as f64);
    let tails = sweep.tails.map(|t| t as f64);
    let tube = Tube { id, radii, tails };
    match path {
        Path::Line { from, to } => {
            let along = unit(sub(to, from)).ok_or_else(|| short("the trace has no length"))?;
            let from = sub(from, times(along, tails[0]));
            let to = add(to, times(along, tails[1]));
            Ok(tube.straight(from, to, along))
        }
        Path::Arc { centre, x, y, turn } => tube.bent(centre, x, y, turn),
        Path::Helix {
            centre,
            x,
            y,
            rise,
            turn,
        } => tube.wound(centre, x, y, rise, turn, tolerance),
    }
}

fn short(why: &str) -> Flaw {
    Flaw::new(Code::GeometryDimension, "/trace".into(), why)
}

/// What the trace runs along. Only a line of the parameters keeps a plane's or a
/// cylinder's trace to one of three.
fn path(sweep: &RoundSweep, on: &Surface) -> Result<Path, Flaw> {
    let [from, to] = sweep.trace.interval.f64();
    let unknown = |at: &str, what: &str| {
        let why = format!(
            "REDA can sweep a round section along a line, an arc or a helix, and can't yet \
             bound one along {what}"
        );
        Err(Flaw::new(Code::GeometryUnproven, at.into(), why))
    };
    let kind = |surface: &Surface| match surface {
        Surface::Plane { .. } => "a plane",
        Surface::Cylinder { .. } => "a cylinder",
        Surface::Cone { .. } => "a cone",
        Surface::Sphere { .. } => "a sphere",
        Surface::Torus { .. } => "a torus",
        Surface::Extrusion { .. } => "an extrusion",
        Surface::Revolution { .. } => "a revolution",
        Surface::Spline { .. } => "a spline surface",
    };
    match (on, &sweep.trace.uv) {
        (Surface::Plane { frame }, Curve::Line { origin, direction }) => {
            let at = Rigid::of_frame(frame);
            let (o, d) = (origin.f64(), direction.f64());
            let place = |t: f64| at.apply([o[0] + d[0] * t, o[1] + d[1] * t, 0.0]);
            Ok(Path::Line {
                from: place(from),
                to: place(to),
            })
        }
        (
            Surface::Plane { frame },
            Curve::Conic {
                center,
                x,
                y,
                kind: Conic::Ellipse,
            },
        ) => {
            let at = Rigid::of_frame(frame);
            let turned = |v: [f64; 2]| at.apply_vector([v[0], v[1], 0.0]);
            let (x, y) = (turned(x.f64()), turned(y.f64()));
            let (a, b) = (length(x), length(y));
            if (a - b).abs() > 1e-9 * a || dot(x, y).abs() > 1e-9 * a * b {
                return unknown("/trace/uv", "an ellipse");
            }
            let [u, v] = center.f64();
            Ok(Path::Arc {
                centre: at.apply([u, v, 0.0]),
                x,
                y,
                turn: [from, to],
            })
        }
        (Surface::Cylinder { frame, radius }, Curve::Line { origin, direction }) => {
            let (at, r) = (Rigid::of_frame(frame), radius.f64());
            let ([u, v], [du, dv]) = (origin.f64(), direction.f64());
            let axis = at.apply_vector([0.0, 0.0, 1.0]);
            if du == 0.0 {
                let place = |t: f64| at.apply([r * u.cos(), r * u.sin(), v + dv * t]);
                return Ok(Path::Line {
                    from: place(from),
                    to: place(to),
                });
            }
            // Counted from where the trace starts, and always rising.
            let start = u + du * from;
            let hand = du.signum();
            let x = at.apply_vector([r * start.cos(), r * start.sin(), 0.0]);
            let y = at.apply_vector([-r * start.sin() * hand, r * start.cos() * hand, 0.0]);
            let centre = at.apply([0.0, 0.0, v + dv * from]);
            let turn = [0.0, du.abs() * (to - from)];
            Ok(match dv == 0.0 {
                true => Path::Arc { centre, x, y, turn },
                false => Path::Helix {
                    centre,
                    x,
                    y,
                    rise: times(axis, dv / du.abs()),
                    turn,
                },
            })
        }
        (Surface::Plane { .. } | Surface::Cylinder { .. }, Curve::Conic { .. }) => {
            unknown("/trace/uv", "this conic")
        }
        (Surface::Plane { .. } | Surface::Cylinder { .. }, Curve::Spline { .. }) => {
            unknown("/trace/uv", "a spline")
        }
        (other, _) => unknown("/trace/support", &format!("a trace on {}", kind(other))),
    }
}

/// A section of the tube: its middle, and the two directions its circle runs from and to.
/// The tube goes on along `x × y`.
#[derive(Clone, Copy)]
struct Section {
    at: V,
    x: V,
    y: V,
}

impl Section {
    fn along(&self) -> V {
        cross(self.x, self.y)
    }

    fn moved(&self, by: f64) -> Section {
        Section {
            at: add(self.at, times(self.along(), by)),
            ..*self
        }
    }

    /// The place `p` across it, in mm.
    fn off(&self, p: [f64; 2]) -> V {
        let across = add(times(self.x, p[0]), times(self.y, p[1]));
        times(add(self.at, across), MM)
    }

    /// The place `out` from the middle where the circle starts, in mm.
    fn start(&self, out: f64) -> V {
        times(add(self.at, times(self.x, out)), MM)
    }

    fn circle(&self, radius: f64) -> CadCurve<3> {
        CadCurve::Circle {
            basis: basis(times(self.at, MM), self.x, self.y, self.along()),
            radius: real(radius * MM),
        }
    }
}

struct Tube {
    id: Uuid,
    radii: [f64; 2],
    tails: [f64; 2],
}

/// A circle of the tube's wall at a section, with the vertex it starts at.
#[derive(Clone, Copy)]
struct Rim {
    vertex: i64,
    edge: i64,
}

impl Tube {
    /// The wall's radii, and which way each faces.
    fn walls(&self) -> Vec<(f64, i8)> {
        let mut walls = vec![(self.radii[1], 1)];
        if self.radii[0] > 0.0 {
            walls.push((self.radii[0], -1));
        }
        walls
    }

    fn rim(draft: &mut Draft, section: &Section, radius: f64) -> Rim {
        let vertex = draft.vertex(section.start(radius));
        let edge = draft.edge([vertex; 2], section.circle(radius), [0.0, TAU]);
        Rim { vertex, edge }
    }

    /// The flat end at `section`, facing on (1) or back (−1).
    fn cap(draft: &mut Draft, section: &Section, sign: i8, rims: &[Rim], traces: &[CadCurve<2>]) {
        let plane = basis(times(section.at, MM), section.x, section.y, section.along());
        let loops = (rims.iter().zip(traces).enumerate())
            // The hole runs the other way round.
            .map(|(i, (rim, trace))| {
                let edge = if i == 0 { rim.edge } else { -rim.edge };
                vec![(edge, trace.clone())]
            });
        draft.face(sign, CadSurface::Plane(plane), loops.collect());
    }

    fn round_cap(&self, draft: &mut Draft, section: &Section, sign: i8, rims: &[Rim]) {
        let traces: Vec<CadCurve<2>> = (self.walls().iter())
            .map(|(radius, _)| CadCurve::Circle {
                basis: crate::geometry::Basis(
                    point([0.0; 2]),
                    point([1.0, 0.0]),
                    point([0.0, 1.0]),
                    None,
                ),
                radius: real(radius * MM),
            })
            .collect();
        Tube::cap(draft, section, sign, rims, &traces);
    }

    /// A straight wall between two sections.
    fn drum(draft: &mut Draft, from: &Section, long: f64, wall: (f64, i8), rims: [Rim; 2]) {
        let (radius, sign) = wall;
        let long = long * MM;
        let ends = rims.map(|r| r.vertex);
        let seam = draft.edge(ends, line(from.start(radius), from.along()), [0.0, long]);
        let surface = CadSurface::Cylinder {
            basis: basis(times(from.at, MM), from.x, from.y, from.along()),
            radius: real(radius * MM),
        };
        let uses = vec![
            (rims[0].edge, line([0.0, 0.0], [1.0, 0.0])),
            (seam, line([TAU, 0.0], [0.0, 1.0])),
            (-rims[1].edge, line([0.0, long], [1.0, 0.0])),
            (-seam, line([0.0, 0.0], [0.0, 1.0])),
        ];
        draft.face(sign, surface, vec![uses]);
    }

    fn straight(&self, from: V, to: V, along: V) -> Explicit {
        let x = crate::brep::curve::square_to(along);
        let start = Section {
            at: from,
            x,
            y: cross(along, x),
        };
        let long = length(sub(to, from));
        let end = start.moved(long);
        let mut draft = Draft::new(self.id);
        let mut rims = [Vec::new(), Vec::new()];
        for wall in self.walls() {
            let pair = [&start, &end].map(|s| Tube::rim(&mut draft, s, wall.0));
            Tube::drum(&mut draft, &start, long, wall, pair);
            rims[0].push(pair[0]);
            rims[1].push(pair[1]);
        }
        self.round_cap(&mut draft, &start, -1, &rims[0]);
        self.round_cap(&mut draft, &end, 1, &rims[1]);
        Explicit {
            brep: draft.finish(),
            error: 0.0,
            exact: false,
        }
    }

    fn bent(&self, centre: V, x: V, y: V, turn: [f64; 2]) -> Result<Explicit, Flaw> {
        let radius = length(x);
        let (Some(x), Some(y)) = (unit(x), unit(y)) else {
            return Err(short("the arc has no radius"));
        };
        let sweep = turn[1] - turn[0];
        let whole = (sweep - TAU).abs() <= 1e-9;
        if sweep > TAU + 1e-9 {
            return Err(short("the arc runs round more than once"));
        }
        if whole && self.tails != [0.0; 2] {
            let why = "a ring has no ends for tails";
            return Err(Flaw::new(Code::GeometryDimension, "/tails".into(), why));
        }
        let up = cross(x, y);
        let section = |t: f64| {
            let out = add(times(x, t.cos()), times(y, t.sin()));
            Section {
                at: add(centre, times(out, radius)),
                x: out,
                y: times(up, -1.0),
            }
        };
        let ends = turn.map(section);
        let mut draft = Draft::new(self.id);
        let mut outer = [Vec::new(), Vec::new()];
        for wall in self.walls() {
            let first = Tube::rim(&mut draft, &ends[0], wall.0);
            let last = match whole {
                true => first,
                false => Tube::rim(&mut draft, &ends[1], wall.0),
            };
            let arc = CadCurve::Circle {
                basis: basis(times(centre, MM), x, y, up),
                radius: real((radius + wall.0) * MM),
            };
            let end = if whole { turn[0] + TAU } else { turn[1] };
            let seam = draft.edge([first.vertex, last.vertex], arc, [turn[0], end]);
            // The ring's own turn runs backwards, so that its sections run as the tube's.
            let surface = CadSurface::Torus {
                basis: basis(times(centre, MM), x, times(y, -1.0), times(up, -1.0)),
                major: real(radius * MM),
                minor: real(wall.0 * MM),
            };
            let uses: Uses = vec![
                (-seam, line([0.0, 0.0], [-1.0, 0.0])),
                (first.edge, line([-turn[0], 0.0], [0.0, 1.0])),
                (seam, line([0.0, TAU], [-1.0, 0.0])),
                (-last.edge, line([-end, 0.0], [0.0, 1.0])),
            ];
            draft.face(wall.1, surface, vec![uses]);
            for (k, rim) in [first, last].into_iter().enumerate() {
                let long = self.tails[k];
                if long == 0.0 {
                    outer[k].push(rim);
                    continue;
                }
                let from = if k == 0 {
                    ends[0].moved(-long)
                } else {
                    ends[1]
                };
                let far = if k == 0 { from } else { from.moved(long) };
                let far = Tube::rim(&mut draft, &far, wall.0);
                let rims = if k == 0 { [far, rim] } else { [rim, far] };
                Tube::drum(&mut draft, &from, long, wall, rims);
                outer[k].push(far);
            }
        }
        if !whole {
            let (start, end) = (ends[0].moved(-self.tails[0]), ends[1].moved(self.tails[1]));
            self.round_cap(&mut draft, &start, -1, &outer[0]);
            self.round_cap(&mut draft, &end, 1, &outer[1]);
        }
        Ok(Explicit {
            brep: draft.finish(),
            error: 0.0,
            exact: false,
        })
    }
}

// A helix.

/// The most spans a winding may take, some 250 turns.
const SPANS: usize = 4_096;

/// A circle's poles about its middle, and their weights: nine, of degree two.
fn circle() -> [([f64; 2], f64); 9] {
    std::array::from_fn(|k| {
        let (s, c) = [
            (0, 1),
            (1, 1),
            (1, 0),
            (1, -1),
            (0, -1),
            (-1, -1),
            (-1, 0),
            (-1, 1),
        ][k % 8];
        let weight = if k % 2 == 1 { FRAC_1_SQRT_2 } else { 1.0 };
        ([f64::from(c), f64::from(s)], weight)
    })
}

fn round_axis() -> SplineAxis {
    SplineAxis {
        degree: 2,
        periodic: false,
        knots: (0..5)
            .map(|k| (real(f64::from(k)), if k % 4 == 0 { 3 } else { 2 }))
            .collect(),
    }
}

/// `offset + slope·t + cos·cos t + sin·sin t`: every function a helix's tube is made of.
#[derive(Clone, Copy)]
struct Wave {
    offset: V,
    /// What each radian adds.
    slope: V,
    cos: V,
    sin: V,
}

impl Wave {
    /// It and its first two derivatives.
    fn at(&self, t: f64) -> [V; 3] {
        let (s, c) = t.sin_cos();
        let round = add(times(self.cos, c), times(self.sin, s));
        let ahead = add(times(self.sin, c), times(self.cos, -s));
        [
            add(add(self.offset, times(self.slope, t)), round),
            add(self.slope, ahead),
            times(round, -1.0),
        ]
    }

    /// The six control points of the quintic that has its value and its first two
    /// derivatives at both ends of a span.
    fn span(&self, from: f64, to: f64) -> [V; 6] {
        let h = to - from;
        let (a, b) = (self.at(from), self.at(to));
        let step = |p: &[V; 3], first: f64, second: f64| {
            let once = times(p[1], first * h);
            add(add(p[0], once), times(p[2], second * h * h))
        };
        [
            a[0],
            step(&a, 0.2, 0.0),
            step(&a, 0.4, 0.05),
            step(&b, -0.4, 0.05),
            step(&b, -0.2, 0.0),
            b[0],
        ]
    }

    /// The poles of the spline whose spans those are, with each inner knot counted three
    /// times: it is as smooth there as the spans' ends say.
    fn poles(&self, spans: usize, turn: [f64; 2]) -> Vec<V> {
        let h = (turn[1] - turn[0]) / spans as f64;
        let knot = |k: usize| {
            if k == spans {
                turn[1]
            } else {
                turn[0] + h * k as f64
            }
        };
        let mut out = Vec::with_capacity(3 * spans + 3);
        for k in 0..spans {
            let p = self.span(knot(k), knot(k + 1));
            if k == 0 {
                out.extend([p[0], p[1], p[2]]);
            }
            out.push(p[3]);
            if k + 1 == spans {
                out.extend([p[4], p[5]]);
            } else {
                // The spans are as long as each other, so this pole, which acts from this
                // span's start to the next one's end, lies as far past the shared knot.
                out.push(sub(times(p[4], 2.0), p[3]));
                out.push(self.span(knot(k + 1), knot(k + 2))[2]);
            }
        }
        out
    }
}

/// How far a quintic that has a function's value and first two derivatives at both ends
/// of a span leaves it, for a sixth derivative of one: half the span to the sixth, over 6!.
const LEAVES: f64 = 1.0 / 46_080.0;

/// The nm a winding's middle line may leave its helix by.
const FINE: f64 = 0.25;

impl Tube {
    fn wound(
        &self,
        centre: V,
        x: V,
        y: V,
        rise: V,
        turn: [f64; 2],
        tolerance: f64,
    ) -> Result<Explicit, Flaw> {
        let radius = length(x);
        let (Some(ex), Some(ey)) = (unit(x), unit(y)) else {
            return Err(short("the helix has no radius"));
        };
        let up = cross(ex, ey);
        let climb = dot(rise, up);
        let long = radius.hypot(climb);
        let (round, steep) = (radius / long, climb / long);
        let middle = Wave {
            offset: centre,
            slope: rise,
            cos: x,
            sin: y,
        };
        let out = Wave {
            offset: [0.0; 3],
            slope: [0.0; 3],
            cos: ex,
            sin: ey,
        };
        let aside = Wave {
            offset: times(up, -round),
            slope: [0.0; 3],
            cos: times(ey, steep),
            sin: times(ex, -steep),
        };
        // From the middle line alone, so that a wire and its insulation are cut alike and
        // share the wall between them pole for pole.
        let sweep = turn[1] - turn[0];
        let leaves = |spans: usize| (sweep / spans as f64).powi(6) * LEAVES;
        let mut spans = ((sweep / (PI / 8.0)).ceil() as usize).max(1);
        while radius * leaves(spans) > FINE && spans <= SPANS {
            spans *= 2;
        }
        let error = (radius + self.radii[1] * (1.0 + steep.abs())) * leaves(spans);
        if spans > SPANS || error > tolerance {
            let why = "the winding is too long for REDA to fit within the tolerance";
            return Err(Flaw::new(Code::GeometryUnproven, "/trace".into(), why));
        }
        let [middle, out, aside] = [middle, out, aside].map(|w| w.poles(spans, turn));
        let last = middle.len() - 1;
        let section = |i: usize| Section {
            at: middle[i],
            x: out[i],
            y: aside[i],
        };
        let along = SplineAxis {
            degree: 5,
            periodic: false,
            knots: (0..=spans)
                .map(|k| {
                    let count = if k % spans == 0 { 6 } else { 3 };
                    (real(k as f64), count)
                })
                .collect(),
        };
        // The wall `radius` out, over sections of which only the first and last are true.
        let wall = |sections: &[Section], radius: f64, axis: &SplineAxis| CadSurface::Spline {
            u: round_axis(),
            v: axis.clone(),
            poles: (circle().iter())
                .map(|(p, weight)| {
                    (sections.iter())
                        .map(|s| (point(s.off(p.map(|v| v * radius))), real(*weight)))
                        .collect()
                })
                .collect(),
        };
        let rim = |draft: &mut Draft, s: &Section, radius: f64| {
            let vertex = draft.vertex(s.start(radius));
            let axis = round_axis();
            let curve = CadCurve::Spline(Spline {
                degree: axis.degree,
                periodic: false,
                knots: axis.knots,
                poles: (circle().iter())
                    .map(|(p, w)| (point(s.off(p.map(|v| v * radius))), real(*w)))
                    .collect(),
            });
            let edge = draft.edge([vertex; 2], curve, [0.0, 4.0]);
            Rim { vertex, edge }
        };
        let uses = |rims: [Rim; 2], seam: i64, long: f64| {
            vec![vec![
                (rims[0].edge, line([0.0, 0.0], [1.0, 0.0])),
                (seam, line([4.0, 0.0], [0.0, 1.0])),
                (-rims[1].edge, line([0.0, long], [1.0, 0.0])),
                (-seam, line([0.0, 0.0], [0.0, 1.0])),
            ]]
        };
        let sections: Vec<Section> = (0..=last).map(section).collect();
        let ends = [sections[0], sections[last]];
        let caps = [ends[0].moved(-self.tails[0]), ends[1].moved(self.tails[1])];
        let mut draft = Draft::new(self.id);
        let mut outer = [Vec::new(), Vec::new()];
        for (radius, sign) in self.walls() {
            let rims = ends.map(|s| rim(&mut draft, &s, radius));
            let seam = CadCurve::Spline(Spline {
                degree: along.degree,
                periodic: false,
                knots: along.knots.clone(),
                poles: (sections.iter())
                    .map(|s| (point(s.start(radius)), Real::Int(1)))
                    .collect(),
            });
            let long = spans as f64;
            let seam = draft.edge(rims.map(|r| r.vertex), seam, [0.0, long]);
            draft.face(
                sign,
                wall(&sections, radius, &along),
                uses(rims, seam, long),
            );
            for k in 0..2 {
                if self.tails[k] == 0.0 {
                    outer[k].push(rims[k]);
                    continue;
                }
                let far = rim(&mut draft, &caps[k], radius);
                let long = self.tails[k] * MM;
                let axis = SplineAxis {
                    degree: 1,
                    periodic: false,
                    knots: vec![(Real::Int(0), 2), (real(long), 2)],
                };
                let (pair, stretch) = match k {
                    0 => ([far, rims[0]], [caps[0], ends[0]]),
                    _ => ([rims[1], far], [ends[1], caps[1]]),
                };
                let from = stretch[0];
                let side = line(from.start(radius), from.along());
                let seam = draft.edge(pair.map(|r| r.vertex), side, [0.0, long]);
                draft.face(sign, wall(&stretch, radius, &axis), uses(pair, seam, long));
                outer[k].push(far);
            }
        }
        let traces: Vec<CadCurve<2>> = (self.walls().iter())
            .map(|(radius, _)| {
                let axis = round_axis();
                CadCurve::Spline(Spline {
                    degree: axis.degree,
                    periodic: false,
                    knots: axis.knots,
                    poles: (circle().iter())
                        .map(|(p, w)| (point(p.map(|v| v * radius * MM)), real(*w)))
                        .collect(),
                })
            })
            .collect();
        for (k, sign) in [(0, -1), (1, 1)] {
            Tube::cap(&mut draft, &caps[k], sign, &outer[k], &traces);
        }
        Ok(Explicit {
            brep: draft.finish(),
            error,
            exact: false,
        })
    }
}
