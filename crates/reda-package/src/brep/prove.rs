//! The proof itself, one stage after another: each needs what the one before it showed.

use std::f64::consts::{FRAC_PI_2, TAU};

use super::closed::Closed;
use super::curve::{
    Curve, PARALLEL, Path, V, add, boxes_meet, distance, length, meet, times, unit,
};
use super::face::{Face, Flat, Side, Use, area, winding};
use super::links::{edge_numbers, ends, vertex_numbers};
use super::surface::{Common, Kind, Surface, Track, Wave, common, wave_of};
use super::{Flaw, Form, Proof, RAYS, Solid};
use crate::geometry::{Basis, Brep, CadCurve, CadSurface, EdgeCurve, Point};
use crate::issue::Code;
use crate::real::Real;
use crate::rigid::{FRAME_TOLERANCE, cross, dot, residual};

/// The nm in a unit of a `brep`.
const UNIT: f64 = 1e6;

/// Found flaws: what is wrong, and what can't be told.
#[derive(Default)]
struct Found {
    wrong: Vec<Flaw>,
    open: Vec<Flaw>,
}

impl Found {
    fn wrong(&mut self, code: Code, at: String, why: impl Into<String>) {
        self.wrong.push(Flaw::new(code, at, why));
    }

    fn open(&mut self, at: String, why: impl Into<String>) {
        self.open.push(Flaw::new(Code::GeometryUnproven, at, why));
    }

    fn is_clean(&self) -> bool {
        self.wrong.is_empty() && self.open.is_empty()
    }

    fn verdict(self) -> Proof {
        match self.wrong.is_empty() {
            true => Proof::Open(self.open),
            false => Proof::Wrong(self.wrong),
        }
    }
}

pub(super) fn prove(b: &Brep, tolerance: f64) -> Proof {
    let mut found = Found::default();
    let solid = shapes(b, tolerance, &mut found);
    let Some(solid) = solid.filter(|_| found.is_clean()) else {
        return found.verdict();
    };
    let names = Names::of(b);
    let stages: [fn(&Closed, &Names, f64, &mut Found); 4] =
        [loops, edges_apart, faces_apart, shells];
    for stage in stages {
        stage(&solid, &names, tolerance, &mut found);
        if !found.is_clean() {
            return found.verdict();
        }
    }
    Proof::Proven(Box::new(Solid(Form::Closed(solid))))
}

/// `b` in nm with nothing proved of it, to measure what was proved before.
pub(super) fn unproven(b: &Brep, tolerance: f64) -> Option<Closed> {
    let mut found = Found::default();
    shapes(b, tolerance, &mut found).filter(|_| found.is_clean())
}

/// The pointer to each face, and each edge's ends.
struct Names {
    faces: Vec<String>,
    ends: Vec<[usize; 2]>,
}

impl Names {
    fn of(b: &Brep) -> Names {
        let vertices = vertex_numbers(b);
        let faces = b.shells.iter().enumerate();
        Names {
            faces: faces
                .flat_map(|(s, shell)| {
                    (0..shell.1.len()).map(move |f| format!("/shells/{s}/1/{f}"))
                })
                .collect(),
            ends: b.edges.iter().map(|e| ends(e, &vertices)).collect(),
        }
    }

    /// The vertices edges `a` and `b` both end at.
    fn shared(&self, a: usize, b: usize) -> impl Iterator<Item = usize> + '_ {
        (self.ends[a].into_iter()).filter(move |v| self.ends[b].contains(v))
    }
}

// Stage 1: every surface, edge and loop in nm, and each edge on its faces.

fn point(p: &Point<3>) -> V {
    p.f64().map(|v| v * UNIT)
}

/// A basis as unit axes; `None` when it isn't square, of unit length and three-handed.
fn axes(b: &Basis<3>) -> Option<(V, V, V, V)> {
    let (x, y) = (b.1.f64(), b.2.f64());
    let z = b.3.as_ref()?.f64();
    let normal = cross(x, y);
    let off = (0..3).fold(0.0f64, |m, i| m.max((z[i].abs() - normal[i].abs()).abs()));
    let square = residual(x, y) <= FRAME_TOLERANCE
        && off <= FRAME_TOLERANCE
        && (dot(normal, z).abs() - 1.0).abs() <= 4.0 * FRAME_TOLERANCE;
    square.then(|| (point(&b.0), x, y, z))
}

const NOT_SQUARE: &str = "the axes are not square and of unit length";

/// The surface in nm; `Ok(None)` for a kind that isn't covered, `Err` for a false one.
fn surface(s: &CadSurface) -> Result<Option<Surface>, (Code, &'static str)> {
    let positive = |r: &Real| {
        let r = r.f64() * UNIT;
        match r > 0.0 {
            true => Ok(r),
            false => Err((Code::GeometryDimension, "a radius must be above zero")),
        }
    };
    let (basis, kind) = match s {
        CadSurface::Plane(basis) => (basis, Kind::Plane),
        CadSurface::Cylinder { basis, radius } => {
            let radius = positive(radius)?;
            (basis, Kind::Cylinder { radius })
        }
        CadSurface::Sphere { basis, radius } => {
            let radius = positive(radius)?;
            (basis, Kind::Sphere { radius })
        }
        CadSurface::Cone {
            basis,
            angle,
            radius,
        } => {
            let (angle, radius) = (angle.f64(), radius.f64() * UNIT);
            if radius < 0.0 || angle == 0.0 || angle.abs() >= FRAC_PI_2 {
                let why = "a cone needs a radius of zero or more and an angle under a right one";
                return Err((Code::GeometryDimension, why));
            }
            let (sin, cos) = angle.sin_cos();
            (basis, Kind::Cone { radius, sin, cos })
        }
        CadSurface::Torus {
            basis,
            major,
            minor,
        } => {
            let (major, minor) = (positive(major)?, positive(minor)?);
            if minor >= major {
                return Ok(None);
            }
            (basis, Kind::Torus { major, minor })
        }
        CadSurface::Extrusion { .. }
        | CadSurface::Revolution { .. }
        | CadSurface::Spline { .. } => {
            return Ok(None);
        }
    };
    let (origin, x, y, z) = axes(basis).ok_or((Code::GeometryFrame, NOT_SQUARE))?;
    Ok(Some(Surface {
        kind,
        origin,
        x,
        y,
        z,
    }))
}

/// An edge's curve and its nm (or radians) per unit of the edge's parameter.
fn path(c: &EdgeCurve) -> Result<Option<(Path, f64)>, (Code, &'static str)> {
    match c {
        EdgeCurve::Exact(CadCurve::Line { origin, direction }) => {
            let d = direction.f64();
            let along = unit(d).ok_or((Code::GeometryDimension, "the direction has no length"))?;
            let at = point(origin);
            Ok(Some((Path::Line { at, along }, length(d) * UNIT)))
        }
        EdgeCurve::Exact(CadCurve::Circle { basis, radius }) => {
            let (centre, x, y, _) = axes(basis).ok_or((Code::GeometryFrame, NOT_SQUARE))?;
            let radius = radius.f64() * UNIT;
            if radius <= 0.0 {
                return Err((Code::GeometryDimension, "a radius must be above zero"));
            }
            Ok(Some((
                Path::Circle {
                    centre,
                    x,
                    y,
                    radius,
                },
                1.0,
            )))
        }
        _ => Ok(None),
    }
}

/// A face's parameter curve in the chart's units.
fn track(c: &CadCurve<2>, units: [f64; 2]) -> Result<Option<Track>, (Code, &'static str)> {
    let scaled = |p: &Point<2>| {
        let p = p.f64();
        [p[0] * units[0], p[1] * units[1]]
    };
    Ok(match c {
        CadCurve::Line { origin, direction } => Some(Track::Straight {
            at: scaled(origin),
            rate: scaled(direction),
        }),
        // Round in a chart is round on the surface only where both units are lengths.
        CadCurve::Circle { basis, radius } if units[0] == units[1] && units[0] == UNIT => {
            let (x, y) = (basis.1.f64(), basis.2.f64());
            let off = [
                x[0].hypot(x[1]) - 1.0,
                y[0].hypot(y[1]) - 1.0,
                x[0] * y[0] + x[1] * y[1],
            ];
            if off.iter().any(|v| v.abs() > 4.0 * FRAME_TOLERANCE) {
                return Err((Code::GeometryFrame, NOT_SQUARE));
            }
            let radius = radius.f64() * UNIT;
            if radius <= 0.0 {
                return Err((Code::GeometryDimension, "a radius must be above zero"));
            }
            Some(Track::Round {
                centre: scaled(&basis.0),
                x,
                y,
                radius,
            })
        }
        _ => None,
    })
}

/// `t` along an edge as the parameter of its path.
fn stretch(path: Path, rate: f64, interval: [f64; 2]) -> Curve {
    Curve {
        path,
        from: interval[0] * rate,
        to: interval[1] * rate,
    }
}

fn shapes(b: &Brep, tolerance: f64, found: &mut Found) -> Option<Closed> {
    let numbers = vertex_numbers(b);
    let vertices: Vec<V> = b.vertices.iter().map(|v| point(&v.1)).collect();
    // A looser local tolerance would let parts lie further apart than the package says.
    let mut local = |at: String, t: &Real| {
        let t = t.f64() * UNIT;
        if !(0.0..=tolerance * (1.0 + 1e-9)).contains(&t) {
            let why = format!("the tolerance of {t} nm is over the package's {tolerance} nm");
            found.wrong(Code::GeometryDimension, at, why);
        }
    };
    for (i, v) in b.vertices.iter().enumerate() {
        local(format!("/vertices/{i}/2"), &v.2);
    }
    for (i, e) in b.edges.iter().enumerate() {
        local(format!("/edges/{i}/4"), &e.tolerance);
    }
    for (s, shell) in b.shells.iter().enumerate() {
        for (f, face) in shell.1.iter().enumerate() {
            local(format!("/shells/{s}/1/{f}/4"), &face.tolerance);
        }
    }
    let mut sides: Vec<Option<(Side, Wave)>> = Vec::new();
    for (i, e) in b.edges.iter().enumerate() {
        let [start, end] = ends(e, &numbers).map(|v| vertices[v]);
        let interval = [0, 1].map(|k| e.interval.0[k].f64());
        let Some(c) = &e.curve else {
            let still = Wave {
                constant: start,
                rate: [0.0; 3],
                cos: [0.0; 3],
                sin: [0.0; 3],
            };
            sides.push(Some((Side::Point(start), still)));
            continue;
        };
        let at = format!("/edges/{i}/3");
        let side = match path(c) {
            Err((code, why)) => {
                found.wrong(code, at, why);
                None
            }
            Ok(None) => {
                let why = "REDA can prove straight and circular edges only so far";
                found.open(at, why);
                None
            }
            Ok(Some((path, rate))) => {
                let curve = stretch(path, rate, interval);
                let off = [(curve.from, start), (curve.to, end)]
                    .map(|(s, v)| distance(curve.point(s), v))
                    .into_iter()
                    .fold(0.0, f64::max);
                if off > tolerance {
                    let why = format!("an end is {off:.1} nm off its vertex");
                    found.wrong(Code::GeometryEdge, format!("/edges/{i}/1"), why);
                }
                if curve.radius().is_some() && curve.to - curve.from > TAU + PARALLEL {
                    let why = "it goes round more than once";
                    found.wrong(Code::GeometryEdge, format!("/edges/{i}/2"), why);
                }
                if curve.long() <= 4.0 * tolerance {
                    let why = "the edge is no longer than the tolerance can tell";
                    found.open(format!("/edges/{i}"), why);
                }
                Some((Side::Curve(curve), wave_of(&path, rate)))
            }
        };
        sides.push(side);
    }
    let edges = edge_numbers(b);
    let mut faces = Vec::new();
    for (s, shell) in b.shells.iter().enumerate() {
        for (f, face) in shell.1.iter().enumerate() {
            let at = format!("/shells/{s}/1/{f}");
            let support = match surface(&face.surface) {
                Ok(Some(support)) => support,
                Ok(None) => {
                    let why = "REDA can prove planes, cylinders, cones, spheres and open rings \
                               only so far";
                    found.open(format!("{at}/2"), why);
                    continue;
                }
                Err((code, why)) => {
                    found.wrong(code, format!("{at}/2"), why);
                    continue;
                }
            };
            if face.loops.is_empty() {
                found.wrong(Code::GeometryTopology, format!("{at}/3"), "it has no loop");
                continue;
            }
            let units = match support.kind {
                Kind::Plane => [UNIT, UNIT],
                Kind::Cylinder { .. } | Kind::Cone { .. } => [1.0, UNIT],
                Kind::Sphere { .. } | Kind::Torus { .. } => [1.0, 1.0],
            };
            // The widest a cone gets on this face sets the scale of its turns.
            let widest = (face.loops.iter().flatten())
                .filter_map(|u| sides[edges[&u.0.abs()]].as_ref())
                .flat_map(|(side, _)| match side {
                    Side::Curve(c) => vec![c.point(c.from), c.point(c.to)],
                    Side::Point(p) => vec![*p],
                })
                .filter_map(|p| support.bend(p))
                .fold(tolerance, f64::max);
            let scale = support.scale(widest);
            let mut tracks = Vec::new();
            let mut used = Vec::new();
            for (l, list) in face.loops.iter().enumerate() {
                let mut run = Vec::new();
                let mut uses = Vec::new();
                for (u, one) in list.iter().enumerate() {
                    let edge = edges[&one.0.abs()];
                    uses.push(Use {
                        edge,
                        forward: one.0 > 0,
                    });
                    let at = format!("{at}/3/{l}/{u}/1");
                    let interval = [0, 1].map(|k| b.edges[edge].interval.0[k].f64());
                    match track(&one.1, units) {
                        Err((code, why)) => found.wrong(code, at, why),
                        Ok(None) => found.open(
                            at,
                            "REDA can prove straight and circular parameter curves only so far",
                        ),
                        Ok(Some(track)) => {
                            let (track, moved) =
                                straightened(&track, &support, scale, interval, tolerance);
                            if let Some((side, wave)) = &sides[edge] {
                                agree(
                                    (&support, &track, moved),
                                    (side, wave),
                                    interval,
                                    tolerance,
                                    at,
                                    found,
                                );
                            }
                            run.push((track, interval, one.0 > 0));
                        }
                    }
                }
                tracks.push(run);
                used.push(uses);
            }
            let loops: Vec<Vec<Flat>> = (tracks.iter())
                .map(|run| {
                    (run.iter())
                        .map(|(t, interval, forward)| Flat::of(t, *interval, scale, *forward))
                        .collect()
                })
                .collect();
            let mut own: Vec<usize> = used.iter().flatten().map(|u| u.edge).collect();
            own.sort_unstable();
            own.dedup();
            faces.push(Face {
                surface: support,
                sign: f64::from(shell.0) * f64::from(face.sign) * support.hand(),
                shell: s,
                chart: Face::chart_of(&loops),
                uses: used,
                loops,
                scale,
                edges: own,
                span: [[0.0; 3]; 2],
            });
        }
    }
    if !found.is_clean() {
        return None;
    }
    let sides = sides.into_iter().flatten().map(|(side, _)| side).collect();
    Some(Closed::new(
        vertices,
        sides,
        faces,
        b.shells.len(),
        tolerance,
    ))
}

/// `track` with a rate that is only rounding made zero, and the most that moves a point
/// of it, in nm. Curved surfaces have a closed form along their own lines only. `scale` is
/// the face's: at a cone's tip itself a whole turn moves nothing, and yet isn't rounding.
fn straightened(
    track: &Track,
    support: &Surface,
    scale: [f64; 2],
    interval: [f64; 2],
    tolerance: f64,
) -> (Track, f64) {
    let (Track::Straight { at, rate }, false) = (*track, support.kind == Kind::Plane) else {
        return (*track, 0.0);
    };
    let far = interval[0].abs().max(interval[1].abs());
    let mut out = rate;
    let mut moved = 0.0;
    for i in 0..2 {
        let step = rate[i].abs() * far * scale[i];
        if rate[i] != 0.0 && step <= tolerance * 1e-3 {
            out[i] = 0.0;
            moved += step;
        }
    }
    (Track::Straight { at, rate: out }, moved)
}

/// Whether an edge runs where its face says, over the whole interval.
fn agree(
    (support, track, moved): (&Surface, &Track, f64),
    (side, wave): (&Side, &Wave),
    interval: [f64; 2],
    tolerance: f64,
    at: String,
    found: &mut Found,
) {
    let collapsed = matches!(side, Side::Point(_));
    let apart = |t: f64| distance(support.point(track.at(t)), wave.at(t));
    let worst = match support.follow(track) {
        Some(on) => on.minus(wave).most(interval[0], interval[1]) + moved,
        None => f64::INFINITY,
    };
    if worst <= tolerance {
        return;
    }
    // Not proved: a single point that is off disproves it.
    let seen = (0..=64)
        .map(|i| apart(interval[0] + (interval[1] - interval[0]) * f64::from(i) / 64.0))
        .fold(0.0, f64::max);
    match (seen > tolerance, collapsed) {
        (true, true) => {
            let why = format!("the side doesn't stay at its vertex: it gets {seen:.1} nm away");
            found.wrong(Code::GeometryEdge, at, why);
        }
        (true, false) => {
            let why = format!("on this face the edge runs {seen:.1} nm off its own curve");
            found.wrong(Code::GeometryEdge, at, why);
        }
        (false, _) => {
            let why = "REDA can't bound how far the edge is off this face";
            found.open(at, why);
        }
    }
}

// Stage 2: the loops of each face.

fn loops(solid: &Closed, names: &Names, tolerance: f64, found: &mut Found) {
    for (face, name) in solid.faces.iter().zip(&names.faces) {
        let mut closed = true;
        for (l, list) in face.loops.iter().enumerate() {
            for (u, flat) in list.iter().enumerate() {
                let next = &list[(u + 1) % list.len()];
                let (a, b) = (flat.at(1.0), next.at(0.0));
                if (a[0] - b[0]).hypot(a[1] - b[1]) > 2.0 * tolerance {
                    closed = false;
                    let why = "the loop doesn't close in the face's parameters here; a face \
                               that goes right round needs a seam";
                    found.wrong(Code::GeometryEdge, format!("{name}/3/{l}/{u}/1"), why);
                }
            }
        }
        if !closed {
            continue;
        }
        if !face.is_single(tolerance) {
            let why = "the face goes round its surface more than once, or past its end";
            found.wrong(Code::GeometryOrientation, format!("{name}/3"), why);
            continue;
        }
        let areas: Vec<f64> = face.loops.iter().map(|l| area(l)).collect();
        if areas.iter().any(|a| a.abs() <= tolerance * tolerance) {
            found.open(format!("{name}/3"), "a loop encloses next to nothing");
            continue;
        }
        let outer: Vec<usize> = (0..areas.len()).filter(|i| areas[*i] > 0.0).collect();
        let [outer] = outer[..] else {
            let why = format!(
                "{} loops run counter-clockwise, not one: the outside does, holes run the \
                 other way",
                outer.len()
            );
            found.wrong(Code::GeometryOrientation, format!("{name}/3"), why);
            continue;
        };
        for (l, hole) in face.loops.iter().enumerate().filter(|(l, _)| *l != outer) {
            // No two edges cross, as is shown next, so one point stands for the loop.
            let p = hole[0].at(0.5);
            let around = |o: usize| winding(&face.loops[o], p);
            if around(outer) != 1
                || (0..face.loops.len()).any(|o| o != outer && o != l && around(o) != 0)
            {
                let why = "the hole isn't inside the face's outside, or is inside another";
                found.wrong(Code::GeometryOrientation, format!("{name}/3/{l}"), why);
            }
        }
    }
}

/// How far from a vertex two curves (or surfaces) that both go through it may still be
/// within `tolerance` of each other because they bend: the chord whose height that is.
fn band(bends: [Option<f64>; 2], tolerance: f64) -> f64 {
    let curved: f64 = bends.iter().flatten().map(|r| 1.0 / r).sum();
    match curved > 0.0 {
        true => 2.0 * tolerance + (8.0 * tolerance / curved).sqrt(),
        false => 2.0 * tolerance,
    }
}

// Stage 3: no two edges meet but at a vertex they share.

fn edges_apart(solid: &Closed, names: &Names, tolerance: f64, found: &mut Found) {
    for (i, p) in solid.vertices.iter().enumerate() {
        let near = |j: &usize| distance(*p, solid.vertices[*j]) <= 2.0 * tolerance;
        let Some(j) = (0..i).find(near) else {
            continue;
        };
        let at = format!("/vertices/{i}");
        // The ends of a short edge are near each other by right. Any other two at one
        // place are parts of the solid that touch, such as a shell that is there twice.
        let joined = (names.ends.iter()).any(|e| e.contains(&i) && e.contains(&j));
        match !joined && distance(*p, solid.vertices[j]) <= tolerance {
            true => {
                let why = format!("it meets /vertices/{j} at {}", place(*p));
                found.wrong(Code::GeometryContact, at, why);
            }
            false => {
                let why = format!("it is where /vertices/{j} is, to within the tolerance");
                found.open(at, why);
            }
        }
    }
    if !found.is_clean() {
        return;
    }
    let curves: Vec<(usize, &Curve, [V; 2])> = (solid.sides.iter().enumerate())
        .filter_map(|(i, s)| s.curve().map(|c| (i, c, c.span())))
        .collect();
    for (k, (i, a, span)) in curves.iter().enumerate() {
        for (j, b, other) in &curves[k + 1..] {
            if !boxes_meet(span, other, tolerance) {
                continue;
            }
            let shared: Vec<usize> = names.shared(*i, *j).collect();
            let room = band([a.radius(), b.radius()], tolerance)
                .min(a.long().min(b.long()) / 4.0)
                .max(2.0 * tolerance);
            let stray = (meet(a, b, tolerance).into_iter())
                .map(|s| a.point(s))
                .find(|p| (shared.iter()).all(|v| distance(*p, solid.vertices[*v]) > room));
            if let Some(p) = stray {
                let why = format!("it meets /edges/{j} at {}", place(p));
                found.wrong(Code::GeometryContact, format!("/edges/{i}"), why);
                continue;
            }
            // Two that leave a vertex the same way have nothing between them there.
            for v in shared {
                let away = |edge: usize, c: &Curve| {
                    (0..2)
                        .filter(|end| names.ends[edge][*end] == v)
                        .map(|end| match end {
                            0 => c.tangent(c.from),
                            _ => times(c.tangent(c.to), -1.0),
                        })
                        .collect::<Vec<V>>()
                };
                let (from_a, from_b) = (away(*i, a), away(*j, b));
                let folded = from_a.iter().any(|d| {
                    (from_b.iter()).any(|e| dot(*d, *e) > 0.0 && length(cross(*d, *e)) < 1e-6)
                });
                if folded {
                    let why = format!("it leaves /vertices/{v} the same way as /edges/{j}");
                    found.open(format!("/edges/{i}"), why);
                }
            }
        }
    }
}

fn place(p: V) -> String {
    let [x, y, z] = p.map(|v| v.round());
    format!("({x}, {y}, {z}) nm")
}

// Stage 4: no two faces meet but along an edge or at a vertex they share.

/// Two faces side by side, and what they share.
struct Pair<'a> {
    solid: &'a Closed,
    a: &'a Face,
    b: &'a Face,
    edges: Vec<usize>,
    vertices: Vec<usize>,
    tolerance: f64,
}

impl Pair<'_> {
    /// Whether `p` is where the two are allowed to meet, with `room` round it.
    fn is_shared(&self, p: V, room: f64) -> bool {
        (self.vertices.iter()).any(|v| distance(self.solid.vertices[*v], p) <= room)
            || (self.edges.iter()).any(|e| self.solid.sides[*e].nearest(p) <= room)
    }

    /// Whether a point on both surfaces is on both faces and not where they may meet.
    /// Two edges that touch were found before, so one of the faces is well there.
    fn offends(&self, p: V) -> bool {
        let gap = self.tolerance;
        // A face with a hundred holes is asked this for every edge of every hole, and
        // nearly all of those are far from the other face.
        if ![self.a, self.b]
            .iter()
            .all(|f| boxes_meet(&f.span, &[p, p], gap))
        {
            return false;
        }
        let (a, b) = (
            self.a.place(&self.solid.sides, p),
            self.b.place(&self.solid.sides, p),
        );
        let meets = a.is_well_inside(gap) && b.is_on(gap) || b.is_well_inside(gap) && a.is_on(gap);
        meets && !self.is_shared(p, self.room(p))
    }

    /// How near a shared edge a meeting still belongs to it: further where the faces run
    /// into each other smoothly.
    fn room(&self, p: V) -> f64 {
        let (a, b) = (&self.a.surface, &self.b.surface);
        match a.is_tangent(b, p) {
            true => band([a.bend(p), b.bend(p)], self.tolerance),
            false => 2.0 * self.tolerance,
        }
    }

    /// The point of `curve`, which is on both surfaces, where the faces wrongly meet.
    fn stray_on(&self, curve: &Curve) -> Option<V> {
        let edges = self.a.edges.iter().chain(&self.b.edges);
        (points_between(curve, edges.map(|e| &self.solid.sides[*e]), self.tolerance).into_iter())
            .map(|s| curve.point(s))
            .find(|p| self.offends(*p))
    }

    /// Where an edge of one face goes through the other: enough to refuse two faces that
    /// cross, not to prove two apart.
    fn pierced(&self) -> Option<V> {
        const STEPS: usize = 64;
        [(self.a, self.b), (self.b, self.a)]
            .into_iter()
            .find_map(|(f, g)| {
                let curves = f.edges.iter().filter_map(|e| self.solid.sides[*e].curve());
                curves.into_iter().find_map(|c| {
                    let off = |s: f64| g.surface.off(c.point(s));
                    let stop = |i: usize| c.from + (c.to - c.from) * i as f64 / STEPS as f64;
                    (0..STEPS).find_map(|i| {
                        let (mut from, mut to) = (stop(i), stop(i + 1));
                        let outside = off(from) > 0.0;
                        if outside == (off(to) > 0.0) {
                            return None;
                        }
                        for _ in 0..60 {
                            let middle = (from + to) / 2.0;
                            match (off(middle) > 0.0) == outside {
                                true => from = middle,
                                false => to = middle,
                            }
                        }
                        Some(c.point(from)).filter(|p| self.offends(*p))
                    })
                })
            })
    }

    /// Whether two faces of one surface lie side by side on it. No edges cross, so one
    /// overlaps the other only if a point beside one of its edges is on the other.
    fn overlap(&self) -> Apart {
        let sides = &self.solid.sides;
        let gap = self.tolerance;
        for (f, g) in [(self.a, self.b), (self.b, self.a)] {
            let inner = f.inner(sides, gap);
            let on = (inner.iter()).find(|p| g.place(sides, **p).is_well_inside(gap));
            if let Some(p) = on {
                return Apart::No(*p);
            }
            // Too narrow to have an inside that the tolerance can tell.
            if inner.is_empty() {
                return Apart::Unknown;
            }
        }
        Apart::Yes
    }
}

/// The points of `curve` that stand for all of it: where it meets one of `sides`, and
/// one between each two of these. Between them it stays inside or outside every face
/// those edges bound.
fn points_between<'a>(
    curve: &Curve,
    sides: impl Iterator<Item = &'a Side>,
    tolerance: f64,
) -> Vec<f64> {
    let mut stops = vec![curve.from, curve.to];
    for side in sides {
        match side {
            Side::Curve(c) => stops.extend(meet(curve, c, tolerance)),
            Side::Point(p) => stops.push(curve.nearest(*p).0),
        }
    }
    stops.sort_by(f64::total_cmp);
    let middles: Vec<f64> = stops.windows(2).map(|w| (w[0] + w[1]) / 2.0).collect();
    stops.extend(middles);
    stops
}

/// What is known of two faces.
enum Apart {
    Yes,
    /// They meet here.
    No(V),
    Unknown,
}

fn faces_apart(solid: &Closed, names: &Names, tolerance: f64, found: &mut Found) {
    let corners: Vec<Vec<usize>> = (solid.faces.iter())
        .map(|f| {
            let mut all: Vec<usize> = f.edges.iter().flat_map(|e| names.ends[*e]).collect();
            all.sort_unstable();
            all.dedup();
            all
        })
        .collect();
    for (i, a) in solid.faces.iter().enumerate() {
        for (j, b) in solid.faces.iter().enumerate().skip(i + 1) {
            if !boxes_meet(&a.span, &b.span, tolerance) {
                continue;
            }
            let both = |x: &[usize], y: &[usize]| -> Vec<usize> {
                x.iter().copied().filter(|v| y.contains(v)).collect()
            };
            let pair = Pair {
                solid,
                a,
                b,
                edges: both(&a.edges, &b.edges),
                vertices: both(&corners[i], &corners[j]),
                tolerance,
            };
            let (name, other) = (&names.faces[i], &names.faces[j]);
            match apart(&pair) {
                Apart::Yes => {}
                Apart::No(p) => {
                    let why = format!("the face meets {other} at {}", place(p));
                    found.wrong(Code::GeometryContact, name.clone(), why);
                }
                Apart::Unknown => {
                    let why = format!("REDA can't prove the face apart from {other}");
                    found.open(name.clone(), why);
                }
            }
        }
    }
}

fn apart(pair: &Pair<'_>) -> Apart {
    let (solid, tolerance) = (pair.solid, pair.tolerance);
    let (middle, size) = (solid.middle(), 2.0 * solid.size());
    match common(&pair.a.surface, &pair.b.surface, middle, size, tolerance) {
        Common::Same => pair.overlap(),
        Common::Curves(curves, points) => {
            let on_curve = curves.iter().find_map(|c| pair.stray_on(c));
            let stray = on_curve.or_else(|| points.into_iter().find(|p| pair.offends(*p)));
            stray.map_or(Apart::Yes, Apart::No)
        }
        Common::Unknown if split(pair) => Apart::Yes,
        Common::Unknown => pair.pierced().map_or(Apart::Unknown, Apart::No),
    }
}

/// Whether some plane has one face on each side of it, and what they have on the plane
/// itself is apart but for what they share.
fn split(pair: &Pair<'_>) -> bool {
    let (solid, tolerance) = (pair.solid, pair.tolerance);
    let mut ways: Vec<V> = Vec::new();
    let mut offer = |n: V| {
        if let Some(n) = unit(n)
            && (ways.iter()).all(|w| length(cross(*w, n)) > 1e-6)
        {
            ways.push(n);
        }
    };
    let across: Vec<V> = [pair.a, pair.b]
        .iter()
        .flat_map(|f| {
            (f.edges.iter()).filter_map(|e| match solid.sides[*e].curve()?.path {
                Path::Circle { x, y, .. } => Some(cross(x, y)),
                Path::Line { along, .. } => Some(along),
            })
        })
        .collect();
    across.into_iter().for_each(&mut offer);
    for v in &pair.vertices {
        for f in [pair.a, pair.b] {
            offer(f.surface.normal(solid.vertices[*v]));
        }
    }
    for f in [pair.a, pair.b] {
        offer(f.surface.z);
    }
    let centre = |f: &Face| times(add(f.span[0], f.span[1]), 0.5);
    offer(super::curve::sub(centre(pair.b), centre(pair.a)));
    for i in 0..3 {
        let mut n = [0.0; 3];
        n[i] = 1.0;
        offer(n);
    }
    ways.iter().flat_map(|n| [*n, times(*n, -1.0)]).any(|n| {
        let below = pair.a.reach(&solid.sides, n);
        let above = -pair.b.reach(&solid.sides, times(n, -1.0));
        if below > above + tolerance {
            return false;
        }
        below < above - tolerance || clear_on(pair, n, (below + above) / 2.0)
    })
}

/// What a face has on a plane.
enum Trace {
    /// The face lies in it.
    All,
    Pieces(Vec<Curve>, Vec<V>),
}

/// Whether what the two faces have on the plane `n·p = level` meets only where they may.
fn clear_on(pair: &Pair<'_>, n: V, level: f64) -> bool {
    let solid = pair.solid;
    let plane = Surface::plane(times(n, level), n);
    let (Some(a), Some(b)) = (
        trace(solid, pair.a, &plane, pair.tolerance),
        trace(solid, pair.b, &plane, pair.tolerance),
    ) else {
        return false;
    };
    let gap = pair.tolerance;
    let allowed = |p: V| pair.is_shared(p, pair.room(p).max(4.0 * gap));
    // Nothing of `curves` and `points` is on the face lying in the plane.
    let clear = |flat: &Face, curves: &[Curve], points: &[V]| {
        let sides = || flat.edges.iter().map(|e| &solid.sides[*e]);
        let on = |p: V| flat.place(&solid.sides, p).is_on(gap) && !allowed(p);
        !points.iter().any(|p| on(*p))
            && !(curves.iter())
                .any(|c| (points_between(c, sides(), gap).into_iter()).any(|s| on(c.point(s))))
    };
    match (a, b) {
        (Trace::All, Trace::All) => matches!(pair.overlap(), Apart::Yes),
        (Trace::All, Trace::Pieces(curves, points)) => clear(pair.a, &curves, &points),
        (Trace::Pieces(curves, points), Trace::All) => clear(pair.b, &curves, &points),
        (Trace::Pieces(curves, points), Trace::Pieces(others, singles)) => {
            let near = |p: &V, cs: &[Curve], ps: &[V]| {
                (cs.iter()).any(|c| c.nearest(*p).1 <= gap)
                    || ps.iter().any(|q| distance(*p, *q) <= gap)
            };
            points
                .iter()
                .all(|p| !near(p, &others, &singles) || allowed(*p))
                && singles
                    .iter()
                    .all(|p| !near(p, &curves, &points) || allowed(*p))
                && curves.iter().all(|c| {
                    (others.iter())
                        .flat_map(|o| meet(c, o, gap))
                        .all(|s| allowed(c.point(s)))
                })
        }
    }
}

/// The parts of `face` on `plane`, which it doesn't go through; `None` when they have no
/// closed form.
fn trace(solid: &Closed, face: &Face, plane: &Surface, tolerance: f64) -> Option<Trace> {
    let (middle, size) = (solid.middle(), 2.0 * solid.size());
    let (carriers, mut points) = match common(plane, &face.surface, middle, size, tolerance) {
        Common::Same => return Some(Trace::All),
        Common::Curves(curves, points) => (curves, points),
        Common::Unknown => return None,
    };
    points.retain(|p| face.place(&solid.sides, *p).is_on(tolerance));
    let mut pieces = Vec::new();
    for carrier in &carriers {
        let sides = || face.edges.iter().map(|e| &solid.sides[*e]);
        let mut stops = points_between(carrier, sides(), tolerance);
        stops.sort_by(f64::total_cmp);
        let on = |s: f64| face.place(&solid.sides, carrier.point(s)).is_on(tolerance);
        for pair in stops.windows(2) {
            if on((pair[0] + pair[1]) / 2.0) {
                pieces.push(Curve {
                    from: pair[0],
                    to: pair[1],
                    ..*carrier
                });
            }
        }
        points.extend(
            (stops.iter())
                .filter(|s| on(**s))
                .map(|s| carrier.point(*s)),
        );
    }
    // Corners and edges a tilted surface has on the plane without lying along it.
    for e in &face.edges {
        match &solid.sides[*e] {
            Side::Point(p) if plane.off(*p).abs() <= tolerance => points.push(*p),
            Side::Point(_) => {}
            Side::Curve(c) => {
                if [c.from, c.middle(), c.to]
                    .iter()
                    .all(|s| plane.off(c.point(*s)).abs() <= tolerance)
                {
                    pieces.push(*c);
                }
                for s in [c.from, c.to] {
                    if plane.off(c.point(s)).abs() <= tolerance {
                        points.push(c.point(s));
                    }
                }
            }
        }
    }
    Some(Trace::Pieces(pieces, points))
}

// Stage 5: which side of each shell the material is on, and the voids inside.

fn shells(solid: &Closed, _: &Names, tolerance: f64, found: &mut Found) {
    let mut seats = Vec::new();
    for s in 0..solid.shells {
        let at = format!("/shells/{s}");
        let inner = (solid.faces.iter())
            .filter(|f| f.shell == s)
            .flat_map(|f| f.inner(&solid.sides, tolerance));
        let inner: Vec<V> = inner.take(RAYS.len()).collect();
        let Some(seat) = inner.first() else {
            found.open(at, "no face is wide enough to look through");
            return;
        };
        seats.push(*seat);
        // Coming from outside, the first face met is seen from its outside.
        let enters = (inner.iter()).find_map(|p| {
            RAYS.iter().find_map(|ray| {
                let ray = unit(*ray)?;
                let hits = solid.crossings(s, solid.outside_of(*p, ray), ray)?;
                hits.first().map(|(_, leaves)| !leaves)
            })
        });
        match (enters, s) {
            (None, _) => found.open(at, "REDA can't tell which way it faces"),
            (Some(true), 0) | (Some(false), 1..) => {}
            (Some(false), 0) => {
                let why = "the outside shell faces inwards";
                found.wrong(Code::GeometryOrientation, at, why);
            }
            (Some(true), _) => {
                let why = "the shell of a void must face into the void";
                found.wrong(Code::GeometryOrientation, at, why);
            }
        }
    }
    if !found.is_clean() {
        return;
    }
    for (s, seat) in seats.iter().enumerate().skip(1) {
        let at = format!("/shells/{s}");
        for other in (0..solid.shells).filter(|o| *o != s) {
            let wanted = i64::from(other == 0);
            match solid.winding(other, *seat) {
                None => found.open(at.clone(), "REDA can't tell what it is inside of"),
                Some(around) if around.abs() == wanted => {}
                Some(_) if other == 0 => {
                    let why = "the void isn't inside the solid";
                    found.wrong(Code::GeometryContact, at.clone(), why);
                }
                Some(_) => {
                    let why = format!("the void is inside /shells/{other}");
                    found.wrong(Code::GeometryContact, at.clone(), why);
                }
            }
        }
    }
}
