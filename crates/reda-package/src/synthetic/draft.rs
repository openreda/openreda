//! Drawing a made-up `brep` for tests: vertices and edges by their points, and faces
//! whose parameter curves are worked out from them. It shares nothing with the proof in
//! `crate::brep`, so a test of one isn't a test of both.
//!
//! Points are in mm. A corner is named by its point, so two edges that end at the same
//! point share a vertex.

use std::f64::consts::TAU;

use serde_json::{Value, json};

type P = [f64; 3];

/// A number as a package writes it: an integer, or the bits of a binary64.
pub fn number(v: f64) -> Value {
    match v.fract() == 0.0 && v.abs() < 1e15 {
        true => json!(v as i64),
        false => json!(format!("f:{:016x}", v.to_bits())),
    }
}

fn numbers<const N: usize>(v: [f64; N]) -> Value {
    Value::Array(v.into_iter().map(number).collect())
}

fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: P, b: P) -> P {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn less(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn more(a: P, b: P, s: f64) -> P {
    [a[0] + b[0] * s, a[1] + b[1] * s, a[2] + b[2] * s]
}

fn basis(o: P, x: P, y: P, z: P) -> Value {
    json!([numbers(o), numbers(x), numbers(y), numbers(z)])
}

#[derive(Clone, Copy)]
enum Kind {
    Line { from: P, along: P },
    Round { centre: P, x: P, y: P, radius: f64 },
    Point,
}

struct Drawn {
    ends: [i64; 2],
    interval: [f64; 2],
    kind: Kind,
}

impl Drawn {
    fn at(&self, share: f64) -> P {
        let t = self.interval[0] + (self.interval[1] - self.interval[0]) * share;
        match self.kind {
            Kind::Line { from, along } => more(from, along, t),
            Kind::Round {
                centre,
                x,
                y,
                radius,
            } => more(more(centre, x, radius * t.cos()), y, radius * t.sin()),
            Kind::Point => [0.0; 3],
        }
    }
}

/// A `brep` being drawn.
#[derive(Default)]
pub struct Draft {
    corners: Vec<P>,
    edges: Vec<Drawn>,
    shells: Vec<Value>,
    faces: Vec<Value>,
    next_face: u32,
}

/// A point of an outline that is turned about Z, as its distance from the axis and its
/// height. An arc to the next point comes with its centre, and whether it bulges out
/// (`true`) or is cut in.
pub type Turn = ([f64; 2], Option<([f64; 2], bool)>);

/// A straight parameter curve: where it is at the edge's zero, and its rate.
type Uv = ([f64; 2], [f64; 2]);

impl Draft {
    /// A draft whose faces are numbered from `first` in the order they are drawn.
    pub fn new(first: u32) -> Draft {
        Draft {
            next_face: first,
            ..Draft::default()
        }
    }

    fn corner(&mut self, p: P) -> i64 {
        let found = self.corners.iter().position(|c| {
            let d = less(*c, p);
            dot(d, d) < 1e-18
        });
        let at = found.unwrap_or_else(|| {
            self.corners.push(p);
            self.corners.len() - 1
        });
        at as i64 + 1
    }

    fn edge(&mut self, a: P, b: P, interval: [f64; 2], kind: Kind) -> i64 {
        let ends = [self.corner(a), self.corner(b)];
        self.edges.push(Drawn {
            ends,
            interval,
            kind,
        });
        self.edges.len() as i64
    }

    /// The straight edge from `a` to `b`, the same one whichever way it is asked for.
    pub fn line(&mut self, a: P, b: P) -> i64 {
        let ends = [self.corner(a), self.corner(b)];
        let known = self.edges.iter().position(|e| {
            matches!(e.kind, Kind::Line { .. }) && (e.ends == ends || e.ends == [ends[1], ends[0]])
        });
        if let Some(i) = known {
            return i as i64 + 1;
        }
        let d = less(b, a);
        let long = dot(d, d).sqrt();
        let along = d.map(|v| v / long);
        self.edge(a, b, [0.0, long], Kind::Line { from: a, along })
    }

    /// The arc about `centre` from angle `from` to `to`, turned from X to Y.
    pub fn arc(&mut self, centre: P, x: P, y: P, radius: f64, from: f64, to: f64) -> i64 {
        let at = |t: f64| more(more(centre, x, radius * t.cos()), y, radius * t.sin());
        let (a, b) = (at(from), at(to));
        let kind = Kind::Round {
            centre,
            x,
            y,
            radius,
        };
        self.edge(a, b, [from, to], kind)
    }

    /// The whole circle about `centre`, turned from X to Y.
    pub fn circle(&mut self, centre: P, x: P, y: P, radius: f64) -> i64 {
        self.arc(centre, x, y, radius, 0.0, TAU)
    }

    /// A side collapsed to `p`, over a parameter from `from` to `to`.
    pub fn collapsed(&mut self, p: P, from: f64, to: f64) -> i64 {
        self.edge(p, p, [from, to], Kind::Point)
    }

    fn face(&mut self, sign: i8, surface: Value, loops: Vec<Vec<(i64, Value)>>) {
        let loops: Vec<Vec<Value>> = (loops.into_iter())
            .map(|l| l.into_iter().map(|(e, uv)| json!([e, uv])).collect())
            .collect();
        let id = super::id(self.next_face);
        self.next_face += 1;
        self.faces.push(json!([id, sign, surface, loops, 0]));
    }

    /// The edges of a loop in the order it runs, signed, starting along the first.
    fn chain(&self, edges: &[i64]) -> Vec<i64> {
        let ends = |e: i64| {
            let [a, b] = self.edges[e.unsigned_abs() as usize - 1].ends;
            if e > 0 { [a, b] } else { [b, a] }
        };
        let mut left = edges.to_vec();
        let mut out = vec![left.remove(0)];
        while !left.is_empty() {
            let here = ends(out[out.len() - 1])[1];
            let next = left.iter().position(|e| ends(*e).contains(&here));
            let e = left.remove(next.expect("the edges make a loop"));
            out.push(if ends(e)[0] == here { e } else { -e });
        }
        out
    }

    /// A flat face through `origin` that faces `x` × `y`: its outside, then its holes,
    /// each as edges in any order.
    pub fn flat(&mut self, origin: P, x: P, y: P, loops: &[Vec<i64>]) {
        let on = |p: P| [dot(less(p, origin), x), dot(less(p, origin), y)];
        let turned = |d: P| [dot(d, x), dot(d, y)];
        let mut out = Vec::new();
        for (i, edges) in loops.iter().enumerate() {
            let mut run = self.chain(edges);
            // Twice the area of a polygon through each edge.
            let points: Vec<[f64; 2]> = (run.iter())
                .flat_map(|e| {
                    let edge = &self.edges[e.unsigned_abs() as usize - 1];
                    let shares: [f64; 4] = [0.0, 0.25, 0.5, 0.75];
                    shares.map(|s| on(edge.at(if *e > 0 { s } else { 1.0 - s })))
                })
                .collect();
            let area: f64 = (0..points.len())
                .map(|i| {
                    let (a, b) = (points[i], points[(i + 1) % points.len()]);
                    a[0] * b[1] - a[1] * b[0]
                })
                .sum();
            if (area > 0.0) != (i == 0) {
                run.reverse();
                run.iter_mut().for_each(|e| *e = -*e);
            }
            let with_curves = run.into_iter().map(|e| {
                let uv = match self.edges[e.unsigned_abs() as usize - 1].kind {
                    Kind::Line { from, along } => {
                        json!(["line", numbers(on(from)), numbers(turned(along))])
                    }
                    Kind::Round {
                        centre,
                        x: a,
                        y: b,
                        radius,
                    } => json!([
                        "Circle",
                        [
                            numbers(on(centre)),
                            numbers(turned(a)),
                            numbers(turned(b)),
                            null
                        ],
                        number(radius)
                    ]),
                    Kind::Point => unreachable!("a flat face has no collapsed side"),
                };
                (e, uv)
            });
            out.push(with_curves.collect());
        }
        let surface = json!(["Plane", basis(origin, x, y, cross(x, y))]);
        self.face(1, surface, out);
    }

    /// A curved face with one loop, its parameter curves given.
    pub fn curved(&mut self, sign: i8, surface: Value, uses: &[(i64, Uv)]) {
        let run = uses
            .iter()
            .map(|(e, (at, rate))| (*e, json!(["line", numbers(*at), numbers(*rate)])))
            .collect();
        self.face(sign, surface, vec![run]);
    }

    /// The faces of a block: `outline` counter-clockwise, from `z[0]` to `z[1]`, with
    /// round holes right through. `split` cuts one side into two faces at a height.
    pub fn block(
        &mut self,
        outline: &[[f64; 2]],
        z: [f64; 2],
        holes: &[([f64; 2], f64)],
        split: Option<(usize, f64)>,
    ) {
        let n = outline.len();
        let at = |i: usize, z: f64| [outline[i % n][0], outline[i % n][1], z];
        let (east, north, up) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        let south = [0.0, -1.0, 0.0];
        // The edge up a corner, in two where a split side ends there.
        let mut rises: Vec<Vec<i64>> = Vec::new();
        for i in 0..n {
            let cut = split.filter(|(side, _)| *side == i || (*side + 1) % n == i);
            rises.push(match cut {
                Some((_, h)) => vec![
                    self.line(at(i, z[0]), at(i, h)),
                    self.line(at(i, h), at(i, z[1])),
                ],
                None => vec![self.line(at(i, z[0]), at(i, z[1]))],
            });
        }
        let rings = [0, 1].map(|end| {
            (0..n)
                .map(|i| self.line(at(i, z[end]), at(i + 1, z[end])))
                .collect::<Vec<i64>>()
        });
        for i in 0..n {
            let j = (i + 1) % n;
            let d = less(at(j, 0.0), at(i, 0.0));
            let along = d.map(|v| v / dot(d, d).sqrt());
            match split.filter(|(side, _)| *side == i) {
                Some((_, h)) => {
                    let middle = self.line(at(i, h), at(j, h));
                    let low = vec![rings[0][i], rises[j][0], middle, rises[i][0]];
                    let high = vec![middle, rises[j][1], rings[1][i], rises[i][1]];
                    self.flat(at(i, z[0]), along, up, &[low]);
                    self.flat(at(i, z[0]), along, up, &[high]);
                }
                None => {
                    let mut around = vec![rings[0][i]];
                    around.extend(&rises[j]);
                    around.push(rings[1][i]);
                    around.extend(&rises[i]);
                    self.flat(at(i, z[0]), along, up, &[around]);
                }
            }
        }
        let mut ends = rings.map(|ring| vec![ring]);
        for (centre, radius) in holes {
            let [low, high] =
                z.map(|z| self.circle([centre[0], centre[1], z], east, north, *radius));
            ends[0].push(vec![low]);
            ends[1].push(vec![high]);
            self.tube(
                [centre[0], centre[1], z[0]],
                *radius,
                z[1] - z[0],
                [low, high],
                -1,
            );
        }
        let [low, high] = ends;
        self.flat([0.0, 0.0, z[0]], east, south, &low);
        self.flat([0.0, 0.0, z[1]], east, north, &high);
    }

    /// The whole round wall between two circles, one above the other.
    pub fn tube(&mut self, base: P, radius: f64, height: f64, rims: [i64; 2], sign: i8) {
        let (east, north, up) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        let foot = more(base, east, radius);
        let seam = self.line(foot, more(foot, up, height));
        let surface = json!([
            "CylindricalSurface",
            basis(base, east, north, up),
            number(radius)
        ]);
        self.curved(
            sign,
            surface,
            &[
                (rims[0], ([0.0, 0.0], [1.0, 0.0])),
                (seam, ([TAU, 0.0], [0.0, 1.0])),
                (-rims[1], ([0.0, height], [1.0, 0.0])),
                (-seam, ([0.0, 0.0], [0.0, 1.0])),
            ],
        );
    }

    /// A body turned about Z: from the axis at `profile`'s first height out, along it
    /// and back to the axis at its last.
    pub fn turned(&mut self, profile: &[Turn]) {
        let (east, north, up) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        let south = [0.0, -1.0, 0.0];
        let spot = |p: [f64; 2]| [p[0], 0.0, p[1]];
        let rims: Vec<i64> = (profile.iter())
            .map(|(p, _)| self.circle([0.0, 0.0, p[1]], east, north, p[0]))
            .collect();
        let last = profile.len() - 1;
        self.flat([0.0, 0.0, profile[0].0[1]], east, south, &[vec![rims[0]]]);
        self.flat(
            [0.0, 0.0, profile[last].0[1]],
            east,
            north,
            &[vec![rims[last]]],
        );
        for i in 0..last {
            let ((a, arc), b) = (profile[i], profile[i + 1].0);
            let (low, high) = (rims[i], rims[i + 1]);
            // Round once at the edge's own angle, then along the seam.
            let round = |edge: i64, v: f64| (edge, ([0.0, v], [1.0, 0.0]));
            if let Some((c, bulges)) = arc {
                let radius = (a[0] - c[0]).hypot(a[1] - c[1]);
                let v = |p: [f64; 2]| (p[1] - c[1]).atan2(p[0] - c[0]);
                let from = v(a);
                let to = match bulges {
                    true => from + (v(b) - from).rem_euclid(TAU),
                    false => from - (from - v(b)).rem_euclid(TAU),
                };
                let surface = json!([
                    "ToroidalSurface",
                    basis([0.0, 0.0, c[1]], east, north, up),
                    number(c[0]),
                    number(radius)
                ]);
                let (v0, v1) = (from.min(to), from.max(to));
                let seam = self.arc(spot(c), east, up, radius, v0, v1);
                let (first, second, sign) = match to > from {
                    true => (low, high, 1),
                    false => (high, low, -1),
                };
                self.curved(
                    sign,
                    surface,
                    &[
                        round(first, v0),
                        (seam, ([TAU, 0.0], [0.0, 1.0])),
                        round(-second, v1),
                        (-seam, ([0.0, 0.0], [0.0, 1.0])),
                    ],
                );
            } else if a[1] == b[1] {
                // A ring facing up where the profile turns back in, down where it goes out.
                match b[0] < a[0] {
                    true => self.flat([0.0, 0.0, a[1]], east, north, &[vec![low], vec![high]]),
                    false => self.flat([0.0, 0.0, a[1]], east, south, &[vec![high], vec![low]]),
                }
            } else {
                let seam = self.line(spot(a), spot(b));
                let long = (b[0] - a[0]).hypot(b[1] - a[1]);
                let surface = match a[0] == b[0] {
                    true => json!([
                        "CylindricalSurface",
                        basis([0.0, 0.0, a[1]], east, north, up),
                        number(a[0])
                    ]),
                    false => json!([
                        "ConicalSurface",
                        basis([0.0, 0.0, a[1]], east, north, up),
                        number(((b[0] - a[0]) / (b[1] - a[1])).atan()),
                        number(a[0])
                    ]),
                };
                let up_it_goes = b[1] > a[1];
                let v = if up_it_goes { 1.0 } else { -1.0 };
                let along = [0.0, v];
                let uses = match up_it_goes {
                    true => [
                        round(low, 0.0),
                        (seam, ([TAU, 0.0], along)),
                        round(-high, long),
                        (-seam, ([0.0, 0.0], along)),
                    ],
                    false => [
                        round(high, -long),
                        (-seam, ([TAU, 0.0], along)),
                        round(-low, 0.0),
                        (seam, ([0.0, 0.0], along)),
                    ],
                };
                self.curved(if up_it_goes { 1 } else { -1 }, surface, &uses);
            }
        }
    }

    /// A cone up from a flat foot at the origin to its tip.
    pub fn cone(&mut self, radius: f64, height: f64) {
        let (east, north, up) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        let foot = self.circle([0.0; 3], east, north, radius);
        self.flat([0.0; 3], east, [0.0, -1.0, 0.0], &[vec![foot]]);
        let tip = [0.0, 0.0, height];
        let seam = self.line([radius, 0.0, 0.0], tip);
        let end = self.collapsed(tip, 0.0, TAU);
        let surface = json!([
            "ConicalSurface",
            basis([0.0; 3], east, north, up),
            number((-radius / height).atan()),
            number(radius)
        ]);
        self.curved(
            1,
            surface,
            &[
                (foot, ([0.0, 0.0], [1.0, 0.0])),
                (seam, ([TAU, 0.0], [0.0, 1.0])),
                (-end, ([0.0, radius.hypot(height)], [1.0, 0.0])),
                (-seam, ([0.0, 0.0], [0.0, 1.0])),
            ],
        );
    }

    /// A whole ball, one face from pole to pole.
    pub fn ball(&mut self, centre: P, radius: f64) {
        use std::f64::consts::FRAC_PI_2 as RIGHT;
        let (east, north, up) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        let seam = self.arc(centre, east, up, radius, -RIGHT, RIGHT);
        let [south, top] = [-radius, radius].map(|r| self.collapsed(more(centre, up, r), 0.0, TAU));
        let surface = json!([
            "SphericalSurface",
            basis(centre, east, north, up),
            number(radius)
        ]);
        self.curved(
            1,
            surface,
            &[
                (south, ([0.0, -RIGHT], [1.0, 0.0])),
                (seam, ([TAU, 0.0], [0.0, 1.0])),
                (-top, ([0.0, RIGHT], [1.0, 0.0])),
                (-seam, ([0.0, 0.0], [0.0, 1.0])),
            ],
        );
    }

    /// A ball standing on the plane z = 0, cut flat `clip` below and above its centre.
    pub fn clipped_ball(&mut self, radius: f64, clip: f64) {
        let (east, north, up) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        let centre = [0.0, 0.0, clip];
        let (flat, tilt) = (
            (radius * radius - clip * clip).sqrt(),
            (clip / radius).asin(),
        );
        let [low, high] = [0.0, 2.0 * clip].map(|z| self.circle([0.0, 0.0, z], east, north, flat));
        self.flat([0.0; 3], east, [0.0, -1.0, 0.0], &[vec![low]]);
        self.flat([0.0, 0.0, 2.0 * clip], east, north, &[vec![high]]);
        let seam = self.arc(centre, east, up, radius, -tilt, tilt);
        let surface = json!([
            "SphericalSurface",
            basis(centre, east, north, up),
            number(radius)
        ]);
        self.curved(
            1,
            surface,
            &[
                (low, ([0.0, -tilt], [1.0, 0.0])),
                (seam, ([TAU, 0.0], [0.0, 1.0])),
                (-high, ([0.0, tilt], [1.0, 0.0])),
                (-seam, ([0.0, 0.0], [0.0, 1.0])),
            ],
        );
    }

    /// A whole ring about an axis along Z, one face.
    pub fn ring(&mut self, centre: P, major: f64, minor: f64) {
        let (east, north, up) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        let round = self.circle(centre, east, north, major + minor);
        let through = self.circle(more(centre, east, major), east, up, minor);
        let surface = json!([
            "ToroidalSurface",
            basis(centre, east, north, up),
            number(major),
            number(minor)
        ]);
        self.curved(
            1,
            surface,
            &[
                (round, ([0.0, 0.0], [1.0, 0.0])),
                (through, ([TAU, 0.0], [0.0, 1.0])),
                (-round, ([0.0, TAU], [1.0, 0.0])),
                (-through, ([0.0, 0.0], [0.0, 1.0])),
            ],
        );
    }

    /// A box about the origin with every edge and corner rounded to `radius`: `half` its
    /// size each way.
    pub fn rounded(&mut self, half: P, radius: f64) {
        use std::f64::consts::FRAC_PI_2 as RIGHT;
        let axis = |k: usize, s: f64| {
            let mut v = [0.0; 3];
            v[k] = s;
            v
        };
        // The centre of the ball in the corner at three signs, and the arc of that ball
        // from one axis to another. Every arc is there once for each of the 8 corners.
        let centre = |s: P| [0, 1, 2].map(|k| s[k] * (half[k] - radius));
        let signs = [-1.0, 1.0];
        let mut arcs = std::collections::BTreeMap::new();
        let key = |s: P| s.map(|v| v > 0.0);
        for (a, b) in [(0, 1), (1, 2), (0, 2)] {
            for corner in 0..8 {
                let s = [0, 1, 2].map(|k| signs[corner >> k & 1]);
                let edge = self.arc(centre(s), axis(a, s[a]), axis(b, s[b]), radius, 0.0, RIGHT);
                arcs.insert((a, b, key(s)), edge);
            }
        }
        for corner in 0..8 {
            let s = [0, 1, 2].map(|k| signs[corner >> k & 1]);
            let [x, y, z] = [0, 1, 2].map(|k| axis(k, s[k]));
            let hand = s[0] * s[1] * s[2];
            let tip = self.collapsed(more(centre(s), z, radius), 0.0, RIGHT);
            let surface = json!([
                "SphericalSurface",
                basis(centre(s), x, y, z),
                number(radius)
            ]);
            self.curved(
                hand as i8,
                surface,
                &[
                    (arcs[&(0, 1, key(s))], ([0.0, 0.0], [1.0, 0.0])),
                    (arcs[&(1, 2, key(s))], ([RIGHT, 0.0], [0.0, 1.0])),
                    (-tip, ([0.0, RIGHT], [1.0, 0.0])),
                    (-arcs[&(0, 2, key(s))], ([0.0, 0.0], [0.0, 1.0])),
                ],
            );
        }
        // The quarter tubes along each axis, between the arcs of two corners.
        let mut lines = std::collections::BTreeMap::new();
        for (along, a, b) in [(2, 0, 1), (0, 1, 2), (1, 0, 2)] {
            for quarter in 0..4 {
                let mut s = [0.0; 3];
                (s[a], s[b]) = (signs[quarter & 1], signs[quarter >> 1]);
                let ends = signs.map(|end| {
                    let mut s = s;
                    s[along] = end;
                    s
                });
                let long = 2.0 * (half[along] - radius);
                let [x, y, z] = [axis(a, s[a]), axis(b, s[b]), axis(along, 1.0)];
                let from = centre(ends[0]);
                // The straight sides, where the tube runs into the flat faces.
                let [first, second] = [x, y].map(|d| {
                    let foot = more(from, d, radius);
                    self.line(foot, more(foot, z, long))
                });
                lines.insert((along, a, [s[0], s[1], s[2]].map(|v| v as i8)), first);
                lines.insert((along, b, [s[0], s[1], s[2]].map(|v| v as i8)), second);
                let [low, high] = ends.map(|s| arcs[&(a, b, key(s))]);
                let hand = dot(cross(x, y), z);
                let surface = json!(["CylindricalSurface", basis(from, x, y, z), number(radius)]);
                self.curved(
                    hand as i8,
                    surface,
                    &[
                        (low, ([0.0, 0.0], [1.0, 0.0])),
                        (second, ([RIGHT, 0.0], [0.0, 1.0])),
                        (-high, ([0.0, long], [1.0, 0.0])),
                        (-first, ([0.0, 0.0], [0.0, 1.0])),
                    ],
                );
            }
        }
        for k in 0..3 {
            for s in signs {
                let out = axis(k, s);
                let x = axis((k + 1) % 3, 1.0);
                let y = cross(out, x);
                let around: Vec<i64> = (lines.iter())
                    .filter(|((along, side, at), _)| *along != k && *side == k && at[k] == s as i8)
                    .map(|(_, e)| *e)
                    .collect();
                self.flat(axis(k, s * half[k]), x, y, &[around]);
            }
        }
    }

    /// Closes a shell of the faces drawn since the last: the outside first, then voids.
    pub fn shell(&mut self) {
        let sign = if self.shells.is_empty() { 1 } else { -1 };
        let faces = std::mem::take(&mut self.faces);
        self.shells.push(json!([sign, faces]));
    }

    /// The row of `geometry.json` numbered `n`.
    pub fn brep(&self, n: u32) -> Value {
        let vertices: Vec<Value> = (self.corners.iter().enumerate())
            .map(|(i, p)| json!([i + 1, numbers(*p), 0]))
            .collect();
        let edges: Vec<Value> = (self.edges.iter().enumerate())
            .map(|(i, e)| {
                let curve = match e.kind {
                    Kind::Line { from, along } => {
                        json!(["line", numbers(from), numbers(along)])
                    }
                    Kind::Round {
                        centre,
                        x,
                        y,
                        radius,
                    } => json!(["Circle", basis(centre, x, y, cross(x, y)), number(radius)]),
                    Kind::Point => Value::Null,
                };
                json!([
                    i + 1,
                    [e.ends[0], -e.ends[1]],
                    numbers(e.interval),
                    curve,
                    0
                ])
            })
            .collect();
        json!({
            "id": super::id(n), "type": "brep", "unitNm": 1_000_000,
            "vertices": vertices, "edges": edges, "shells": self.shells,
        })
    }
}
