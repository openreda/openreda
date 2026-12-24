//! Every surface, edge and loop of a `brep` in nm, each edge held to its faces over its
//! whole length, and each face's loops shown to close, to cross nothing and to nest.

use super::arcs::{Apart, Room, apart, simple};
use super::curve::{Curve, size};
use super::face::{Face, Side};
use super::surface::Surface;
use super::{Edge, Found, Free, Rect, UNIT};
use crate::brep::curve::{V, distance};
use crate::brep::links::{edge_numbers, ends, vertex_numbers};
use crate::geometry::{Brep, EdgeCurve};
use crate::issue::Code;
use crate::real::Real;

/// Why a shape makes no curve or surface, by the rule it breaks.
fn code_of(why: &str) -> Code {
    if why.contains("axes") {
        Code::GeometryFrame
    } else {
        Code::GeometryDimension
    }
}

fn edge(b: &Brep, i: usize, ends: [usize; 2], found: &mut Found) -> Option<Edge> {
    let e = &b.edges[i];
    let interval = [0, 1].map(|k| e.interval.0[k].f64());
    let curve = match &e.curve {
        None => None,
        Some(EdgeCurve::Trace(_)) => {
            let why = "REDA can't prove an edge given as a trace on a support";
            found.open(format!("/edges/{i}/3"), why);
            return None;
        }
        Some(EdgeCurve::Exact(c)) => match Curve::of(c, [UNIT; 3], interval[0], interval[1]) {
            Ok(curve) => Some((curve, interval)),
            Err(why) => {
                found.wrong(code_of(why), format!("/edges/{i}/3"), why);
                return None;
            }
        },
    };
    Some(Edge { curve, ends })
}

pub(super) fn shapes(b: &Brep, tolerance: f64, found: &mut Found) -> Option<Free> {
    let numbers = vertex_numbers(b);
    let vertices: Vec<V> = (b.vertices.iter())
        .map(|v| v.1.f64().map(|v| v * UNIT))
        .collect();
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
    let mut edges = Vec::new();
    for (i, e) in b.edges.iter().enumerate() {
        let at = ends(e, &numbers);
        let made = edge(b, i, at, found);
        if let Some(Edge {
            curve: Some((curve, interval)),
            ..
        }) = &made
        {
            let off = (0..2)
                .map(|k| distance(curve.point(interval[k]), vertices[at[k]]))
                .fold(0.0, f64::max);
            if off > tolerance {
                let why = format!("an end is {off:.1} nm off its vertex");
                found.wrong(Code::GeometryEdge, format!("/edges/{i}/1"), why);
            }
            let [low, high] = curve.boxed(interval[0], interval[1]);
            if (0..3).all(|k| high[k] - low[k] <= 4.0 * tolerance) {
                let why = "the edge is no longer than the tolerance can tell";
                found.open(format!("/edges/{i}"), why);
            }
        }
        edges.push(made);
    }
    let by_number = edge_numbers(b);
    let mut faces = Vec::new();
    let mut fine: f64 = 0.0;
    for (s, shell) in b.shells.iter().enumerate() {
        for (f, face) in shell.1.iter().enumerate() {
            let at = format!("/shells/{s}/1/{f}");
            if face.loops.is_empty() {
                found.wrong(Code::GeometryTopology, format!("{at}/3"), "it has no loop");
                continue;
            }
            let Some((loops, chart)) = sides(b, face, &by_number, &at, found) else {
                continue;
            };
            let surface = match Surface::of(&face.surface, &chart) {
                Ok(surface) => surface,
                Err(why) => {
                    found.wrong(code_of(why), format!("{at}/2"), why);
                    continue;
                }
            };
            // A face's sign is about the side U turned to V leads to, whatever its frame.
            let sign = f64::from(shell.0) * f64::from(face.sign);
            for (l, list) in loops.iter().enumerate() {
                for (u, side) in list.iter().enumerate() {
                    if let Some(edge) = &edges[side.edge] {
                        let at = format!("{at}/3/{l}/{u}/1");
                        let off = agree(&surface, side, edge, &vertices, tolerance, at, found);
                        fine = fine.max(off);
                    }
                }
            }
            faces.push(Face::new(surface, sign, s, loops, chart));
        }
    }
    let all: Option<Vec<Edge>> = edges.into_iter().collect();
    (found.is_clean()).then_some(())?;
    Some(Free {
        vertices,
        edges: all?,
        faces,
        shells: b.shells.len(),
        tolerance,
        fine,
        span: [[0.0; 3]; 2],
    })
}

/// A face's loops in its surface's parameters, and a box that holds them.
fn sides(
    b: &Brep,
    face: &crate::geometry::Face,
    numbers: &std::collections::BTreeMap<i64, usize>,
    at: &str,
    found: &mut Found,
) -> Option<(Vec<Vec<Side>>, Rect)> {
    let units = Surface::units(&face.surface);
    let mut loops = Vec::new();
    let mut chart = [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]];
    let mut whole = true;
    for (l, list) in face.loops.iter().enumerate() {
        let mut run = Vec::new();
        for (u, one) in list.iter().enumerate() {
            let edge = numbers[&one.0.abs()];
            let [from, to] = [0, 1].map(|k| b.edges[edge].interval.0[k].f64());
            match Curve::of(&one.1, units, from, to) {
                Ok(flat) => {
                    chart = super::face::hull(&chart, &flat.boxed(from, to));
                    run.push(Side {
                        edge,
                        forward: one.0 > 0,
                        flat,
                        from,
                        to,
                    });
                }
                Err(why) => {
                    found.wrong(code_of(why), format!("{at}/3/{l}/{u}/1"), why);
                    whole = false;
                }
            }
        }
        loops.push(run);
    }
    whole.then_some((loops, chart))
}

/// Whether an edge runs where its face says, over the whole interval: what the two are
/// apart at the middle of a stretch, and the most that can grow over it. Returns what
/// they are surely within.
fn agree(
    surface: &Surface,
    side: &Side,
    edge: &Edge,
    vertices: &[V],
    tolerance: f64,
    at: String,
    found: &mut Found,
) -> f64 {
    // Closer than the tolerance asks, for the sake of what lies beside the edge.
    let aim = tolerance / 50.0;
    let mut most: f64 = 0.0;
    let still = vertices[edge.ends[0]];
    let on_edge = |t: f64| match &edge.curve {
        Some((c, _)) => c.at(t),
        None => (still, [0.0; 3]),
    };
    // Where neither curve has a corner of its own.
    let mut stops: Vec<f64> = (side.flat.within(side.from, side.to))
        .map(|(_, a, _)| a)
        .collect();
    if let Some((c, _)) = &edge.curve {
        stops.extend(c.within(side.from, side.to).map(|(_, a, _)| a));
    }
    stops.push(side.to);
    stops.sort_by(f64::total_cmp);
    let mut open: Vec<(f64, f64, u32)> = (stops.windows(2))
        .filter(|w| w[0] < w[1])
        .map(|w| (w[0], w[1], 0))
        .collect();
    let mut worst: (f64, f64) = (0.0, side.from);
    let mut steps = 0;
    let mut bounded = true;
    while let Some((a, b, depth)) = open.pop() {
        steps += 1;
        let (t, h) = ((a + b) / 2.0, (b - a) / 2.0);
        let (p, dp) = side.flat.at(t);
        let jet = surface.jet(p[0], p[1]);
        let (c, dc) = on_edge(t);
        let off = distance(jet.at, c);
        if off > worst.0 {
            worst = (off, t);
        }
        if off > tolerance {
            break;
        }
        let track = side.flat.piece(t);
        let (bend, curl) = match &edge.curve {
            Some((c, _)) => (c.piece(t).bend, c.piece(t).speed),
            None => ([0.0; 3], [0.0; 3]),
        };
        let part = side.flat.boxed(a, b);
        let limits = surface.limits(&part);
        let speed = [0, 1].map(|k| dp[k].abs() + track.bend[k] * h);
        // How the difference turns, by the chain rule.
        let turn: V = std::array::from_fn(|k| {
            limits.uu[k] * speed[0] * speed[0]
                + 2.0 * limits.uv[k] * speed[0] * speed[1]
                + limits.vv[k] * speed[1] * speed[1]
                + limits.u[k] * track.bend[0]
                + limits.v[k] * track.bend[1]
                + bend[k]
        });
        let apart: V = std::array::from_fn(|k| jet.along(dp)[k] - dc[k]);
        let kinks = (0..2).any(|k| !surface.breaks(k, part[0][k], part[1][k]).is_empty());
        let smooth = if kinks {
            f64::INFINITY
        } else {
            size(apart) * h + size(turn) * h * h / 2.0
        };
        // Over a corner of the surface, only by how fast both can move.
        let rough = (0..3)
            .map(|k| {
                let fast = limits.u[k] * speed[0] + limits.v[k] * speed[1] + curl[k];
                (fast * h).powi(2)
            })
            .sum::<f64>()
            .sqrt();
        let sure = off + smooth.min(rough) + 1e-6;
        if sure <= aim.max(1.25 * off).min(tolerance) {
            most = most.max(sure);
            continue;
        }
        if depth == 50 || steps > 400_000 {
            bounded = false;
            break;
        }
        open.extend([(a, t, depth + 1), (t, b, depth + 1)]);
    }
    let (off, t) = worst;
    if off > tolerance {
        let where_ = super::place(on_edge(t).0);
        let why = match edge.curve {
            None => format!("the side doesn't stay at its vertex: it gets {off:.1} nm away"),
            Some(_) => {
                format!("on this face the edge runs {off:.1} nm off its own curve at {where_}")
            }
        };
        found.wrong(Code::GeometryEdge, at, why);
    } else if !bounded {
        found.open(at, "REDA can't bound how far the edge is off this face");
    }
    most
}

/// Every face's loops, seen in nm.
pub(super) fn loops(solid: &Free, names: &[String], found: &mut Found) {
    let room = solid.room();
    for (face, name) in solid.faces.iter().zip(names) {
        let scale = face.scale;
        if scale.contains(&0.0) {
            found.open(format!("{name}/2"), "the surface has no width");
            continue;
        }
        let mut closed = true;
        let mut ajar: f64 = 0.0;
        for (l, [first, count]) in face.loops.iter().enumerate() {
            for u in 0..*count {
                let side = &face.sides[first + u];
                let next = &face.sides[first + (u + 1) % count];
                let (a, b) = (side.corners()[1], next.corners()[0]);
                let off = [0, 1].map(|k| (a[k] - b[k]) * scale[k]);
                ajar = ajar.max(size(off));
                if size(off) > 2.0 * solid.tolerance {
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
        let room = Room {
            slack: room.gap + ajar,
            ..room
        };
        let flats: Vec<Curve<2>> = (face.sides.iter()).map(|s| s.flat.scaled(scale)).collect();
        let mut fine = true;
        let mut tell = |l: usize, u: usize, p: [f64; 2]| {
            let p = face.surface.point([p[0] / scale[0], p[1] / scale[1]]);
            let why = format!(
                "REDA can't prove the loop free of crossings near {}",
                super::place(p)
            );
            found.open(format!("{name}/3/{l}/{u}/1"), why);
            fine = false;
        };
        for (l, [first, count]) in face.loops.iter().enumerate() {
            for u in 0..*count {
                let i = first + u;
                let one = &face.sides[i];
                let ends = [one.from, one.to];
                if let Apart::Unknown(p) = simple(&flats[i], ends, *count == 1, room) {
                    tell(l, u, p);
                    continue;
                }
                for j in i + 1..face.sides.len() {
                    let other = &face.sides[j];
                    // The end each arrives with, and the one it leaves with.
                    let last = |s: &Side| usize::from(s.forward);
                    let mut joined = Vec::new();
                    if j < first + count {
                        if j == i + 1 {
                            joined.push((last(one), 1 - last(other)));
                        }
                        if u == 0 && j == first + count - 1 {
                            joined.push((1 - last(one), last(other)));
                        }
                    }
                    let pair = (&flats[j], [other.from, other.to]);
                    if let Apart::Unknown(p) = apart((&flats[i], ends), pair, &joined, room) {
                        tell(l, u, p);
                        break;
                    }
                }
            }
        }
        if fine {
            nesting(face, name, found);
        }
    }
}

/// One loop outside, counter-clockwise, and every other a hole in it by itself.
fn nesting(face: &Face, name: &str, found: &mut Found) {
    let areas: Vec<f64> = (0..face.loops.len()).map(|l| face.area(l)).collect();
    let chart = [0, 1].map(|k| face.chart[1][k] - face.chart[0][k]);
    if areas.iter().any(|a| a.abs() <= 1e-9 * chart[0] * chart[1]) {
        found.open(format!("{name}/3"), "a loop encloses next to nothing");
        return;
    }
    let outer: Vec<usize> = (0..areas.len()).filter(|i| areas[*i] > 0.0).collect();
    let [outer] = outer[..] else {
        let why = format!(
            "{} loops run counter-clockwise, not one: the outside does, holes run the other way",
            outer.len()
        );
        found.wrong(Code::GeometryOrientation, format!("{name}/3"), why);
        return;
    };
    let alone = |l: usize| Face {
        sides: face.sides[face.loops[l][0]..][..face.loops[l][1]].to_vec(),
        loops: vec![[0, face.loops[l][1]]],
        ..face.clone()
    };
    let each: Vec<Face> = (0..face.loops.len()).map(alone).collect();
    for l in (0..face.loops.len()).filter(|l| *l != outer) {
        // No two loops cross, so one point stands for the whole of one.
        let side = &each[l].sides[0];
        let p = side.flat.point((side.from + side.to) / 2.0);
        let around = |o: usize| each[o].winding(p);
        let inside = (0..face.loops.len()).filter(|o| *o != l).all(|o| {
            let wanted = i64::from(o == outer);
            around(o) == Some(wanted)
        });
        if !inside {
            let why = "the hole isn't inside the face's outside, or is inside another";
            found.wrong(Code::GeometryOrientation, format!("{name}/3/{l}"), why);
        }
    }
}
