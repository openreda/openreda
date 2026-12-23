//! Plane regions bounded by lines and arcs, kept exact: the board's outline less its
//! Board Cutouts and holes, and the outline of an Extruded Body, as the loops a STEP prism
//! is swept from.
//!
//! A region is the points inside some `add` contour and inside no `cut` contour, each
//! contour read by the even-odd rule. Every edge is split where it meets another, each
//! piece is kept when the region lies on exactly one side of it (turned so the region is on
//! its left), and the kept pieces are joined into loops: counter-clockwise outer loops, each
//! with the clockwise loops of the holes inside it. Lines stay lines and arcs stay arcs, so a
//! hole the Board Outline cuts through (a Castellated Pad) or two holes that overlap still
//! give planes and cylinders, with no polygon approximation.

use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

/// A point in mm.
pub(crate) type P = [f64; 2];

/// Points closer than this (mm) are one point.
const TOL: f64 = 1e-6;

/// What a wall face is made of: the colour it is drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wall {
    /// Board material, at the edge and in an unplated hole.
    Substrate,
    /// A plated hole's barrel.
    Plated,
}

/// The circle an arc runs on, and which way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ArcOn {
    pub c: P,
    pub r: f64,
    pub ccw: bool,
}

/// An edge from `a` to `b`: straight, or along an arc under a full turn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Seg {
    pub a: P,
    pub b: P,
    pub arc: Option<ArcOn>,
    pub wall: Wall,
}

/// One connected piece of a region: its outer loop (counter-clockwise) and its holes
/// (clockwise), each a closed run of edges.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Region {
    pub outer: Vec<Seg>,
    pub holes: Vec<Vec<Seg>>,
}

impl Seg {
    pub fn line(a: P, b: P, wall: Wall) -> Seg {
        Seg {
            a,
            b,
            arc: None,
            wall,
        }
    }

    /// The arc from `a` to `b` about `c`, counter-clockwise when `ccw`.
    pub fn arc(a: P, b: P, c: P, ccw: bool, wall: Wall) -> Seg {
        Seg {
            a,
            b,
            arc: Some(ArcOn {
                c,
                r: dist(a, c),
                ccw,
            }),
            wall,
        }
    }

    /// The start angle and signed sweep of an arc.
    fn angles(&self, arc: &ArcOn) -> (f64, f64) {
        let start = angle(arc.c, self.a);
        let end = angle(arc.c, self.b);
        let sweep = if arc.ccw {
            positive(end - start)
        } else {
            -positive(start - end)
        };
        (start, sweep)
    }

    fn at(&self, t: f64) -> P {
        match &self.arc {
            None => lerp(self.a, self.b, t),
            Some(arc) => {
                let (start, sweep) = self.angles(arc);
                on_circle(arc, start + sweep * t)
            }
        }
    }

    /// The direction of travel at `t`, of unit length.
    fn tangent(&self, t: f64) -> P {
        match &self.arc {
            None => unit(sub(self.b, self.a)),
            Some(arc) => {
                let (start, sweep) = self.angles(arc);
                let (s, c) = (start + sweep * t).sin_cos();
                if arc.ccw { [-s, c] } else { [s, -c] }
            }
        }
    }

    /// Where `p`, on the edge, lies along it, from 0 at `a` to 1 at `b`.
    fn param(&self, p: P) -> f64 {
        match &self.arc {
            None => {
                let d = sub(self.b, self.a);
                dot(sub(p, self.a), d) / dot(d, d)
            }
            Some(arc) => {
                let (start, sweep) = self.angles(arc);
                let raw = if arc.ccw {
                    angle(arc.c, p) - start
                } else {
                    start - angle(arc.c, p)
                };
                let turned = raw.rem_euclid(TAU);
                // Past the end by more than half the gap left reads as before the start.
                let turned = if turned > (sweep.abs() + TAU) / 2.0 {
                    turned - TAU
                } else {
                    turned
                };
                turned / sweep.abs()
            }
        }
    }

    /// Whether `p` lies on the edge, within `TOL`.
    fn contains(&self, p: P) -> bool {
        match &self.arc {
            None => {
                let d = sub(self.b, self.a);
                let t = dot(sub(p, self.a), d) / dot(d, d);
                (-1e-12..=1.0 + 1e-12).contains(&t) && dist(lerp(self.a, self.b, t), p) < TOL
            }
            Some(arc) => {
                (dist(p, arc.c) - arc.r).abs() < TOL && {
                    let t = self.param(p);
                    (-1e-9..=1.0 + 1e-9).contains(&t)
                }
            }
        }
    }

    fn reversed(&self) -> Seg {
        Seg {
            a: self.b,
            b: self.a,
            arc: self.arc.map(|arc| ArcOn {
                ccw: !arc.ccw,
                ..arc
            }),
            wall: self.wall,
        }
    }

    /// Twice the signed area this edge adds to its loop's (Green's theorem).
    fn twice_area(&self) -> f64 {
        let line = self.a[0] * self.b[1] - self.b[0] * self.a[1];
        match &self.arc {
            None => line,
            Some(arc) => {
                let (_, sweep) = self.angles(arc);
                arc.c[0] * (self.b[1] - self.a[1]) - arc.c[1] * (self.b[0] - self.a[0])
                    + arc.r * arc.r * sweep
            }
        }
    }

    fn bounds(&self) -> [f64; 4] {
        match &self.arc {
            None => [
                self.a[0].min(self.b[0]),
                self.a[1].min(self.b[1]),
                self.a[0].max(self.b[0]),
                self.a[1].max(self.b[1]),
            ],
            Some(arc) => [
                arc.c[0] - arc.r,
                arc.c[1] - arc.r,
                arc.c[0] + arc.r,
                arc.c[1] + arc.r,
            ],
        }
    }

    /// Splits an arc sweeping more than a half turn in two, so each wall face of a
    /// cylinder stays under a half turn.
    fn halves(self) -> Vec<Seg> {
        match &self.arc {
            Some(arc) if self.angles(arc).1.abs() > PI + 1e-9 => {
                let mid = self.at(0.5);
                vec![Seg { b: mid, ..self }, Seg { a: mid, ..self }]
            }
            _ => vec![self],
        }
    }
}

/// A closed contour from its edges, end to end; arcs over a half turn are halved.
pub(crate) fn contour(edges: impl IntoIterator<Item = Seg>) -> Vec<Seg> {
    edges
        .into_iter()
        .filter(|s| dist(s.a, s.b) > TOL)
        .flat_map(Seg::halves)
        .collect()
}

/// A full circle about `c`, as two half arcs.
pub(crate) fn circle(c: P, r: f64, wall: Wall) -> Vec<Seg> {
    let (e, w) = ([c[0] + r, c[1]], [c[0] - r, c[1]]);
    vec![Seg::arc(e, w, c, true, wall), Seg::arc(w, e, c, true, wall)]
}

/// The region inside some `add` contour and inside no `cut` contour, in exact loops; an
/// error when the edges don't join up.
pub(crate) fn regions(add: &[Vec<Seg>], cut: &[Vec<Seg>]) -> Result<Vec<Region>, String> {
    let contours: Vec<(&Vec<Seg>, [f64; 4], bool)> = add
        .iter()
        .map(|c| (c, true))
        .chain(cut.iter().map(|c| (c, false)))
        .filter(|(c, _)| c.len() >= 2)
        .map(|(c, adds)| (c, bounds(c), adds))
        .collect();
    let inside = |p: P| {
        let mut added = false;
        for (c, b, adds) in &contours {
            if p[0] < b[0] || p[0] > b[2] || p[1] < b[1] || p[1] > b[3] {
                continue;
            }
            if contains(c, p) {
                if !*adds {
                    return false;
                }
                added = true;
            }
        }
        added
    };
    let segs: Vec<Seg> = contours
        .iter()
        .flat_map(|(c, _, _)| c.iter().copied())
        .collect();
    let mut kept: Vec<Seg> = Vec::new();
    for piece in split(&segs) {
        let mid = piece.at(0.5);
        let t = piece.tangent(0.5);
        let left = [-t[1], t[0]];
        // Off to either side, and a little along, so a probe never sits exactly on the
        // line of another edge's chord (as the middle of a hole's two halves would).
        let probe = 20.0 * TOL;
        let at = add_scaled(mid, t, probe * 0.618_034);
        let l = inside(add_scaled(at, left, probe));
        let r = inside(add_scaled(at, left, -probe));
        match (l, r) {
            (true, false) => kept.push(piece),
            (false, true) => kept.push(piece.reversed()),
            _ => {}
        }
    }
    loops(kept)
}

/// Every edge split at every point where another meets it.
fn split(segs: &[Seg]) -> Vec<Seg> {
    let bounds: Vec<[f64; 4]> = segs.iter().map(Seg::bounds).collect();
    let mut order: Vec<usize> = (0..segs.len()).collect();
    order.sort_by(|&i, &j| bounds[i][0].total_cmp(&bounds[j][0]));
    let mut cuts: Vec<Vec<P>> = vec![Vec::new(); segs.len()];
    for (k, &i) in order.iter().enumerate() {
        for &j in &order[k + 1..] {
            if bounds[j][0] > bounds[i][2] + TOL {
                break;
            }
            if bounds[j][1] > bounds[i][3] + TOL || bounds[i][1] > bounds[j][3] + TOL {
                continue;
            }
            let (s, o) = (&segs[i], &segs[j]);
            for p in crossings(s, o) {
                cuts[i].push(p);
                cuts[j].push(p);
            }
            for p in [o.a, o.b] {
                if s.contains(p) {
                    cuts[i].push(p);
                }
            }
            for p in [s.a, s.b] {
                if o.contains(p) {
                    cuts[j].push(p);
                }
            }
        }
    }
    let mut out = Vec::new();
    for (seg, points) in segs.iter().zip(cuts) {
        let mut at: Vec<(f64, P)> = points
            .into_iter()
            .filter(|&p| dist(p, seg.a) > TOL && dist(p, seg.b) > TOL)
            .map(|p| (seg.param(p), p))
            .collect();
        at.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut from = seg.a;
        for (_, p) in at {
            if dist(p, from) > TOL {
                out.push(Seg {
                    a: from,
                    b: p,
                    ..*seg
                });
                from = p;
            }
        }
        out.push(Seg { a: from, ..*seg });
    }
    out
}

/// Where two edges cross, away from each other's ends' concerns (those are handled as
/// points lying on an edge).
fn crossings(s: &Seg, o: &Seg) -> Vec<P> {
    let candidates = match (&s.arc, &o.arc) {
        (None, None) => {
            let (d, e) = (sub(s.b, s.a), sub(o.b, o.a));
            let den = cross(d, e);
            if den.abs() < 1e-15 * (dot(d, d) * dot(e, e)).sqrt().max(1e-300) {
                return Vec::new();
            }
            let t = cross(sub(o.a, s.a), e) / den;
            vec![add_scaled(s.a, d, t)]
        }
        (None, Some(arc)) => line_circle(s.a, s.b, arc),
        (Some(arc), None) => line_circle(o.a, o.b, arc),
        (Some(p), Some(q)) => circle_circle(p, q),
    };
    candidates
        .into_iter()
        .filter(|&p| s.contains(p) && o.contains(p))
        .collect()
}

fn line_circle(a: P, b: P, arc: &ArcOn) -> Vec<P> {
    let d = sub(b, a);
    let f = sub(a, arc.c);
    let (qa, qb, qc) = (dot(d, d), 2.0 * dot(f, d), dot(f, f) - arc.r * arc.r);
    let disc = qb * qb - 4.0 * qa * qc;
    if disc < 0.0 {
        // A tangent line just missing the circle by rounding still touches it.
        let t = -qb / (2.0 * qa);
        let p = add_scaled(a, d, t);
        return if (dist(p, arc.c) - arc.r).abs() < TOL {
            vec![p]
        } else {
            Vec::new()
        };
    }
    let root = disc.sqrt();
    [(-qb - root) / (2.0 * qa), (-qb + root) / (2.0 * qa)]
        .into_iter()
        .map(|t| add_scaled(a, d, t))
        .collect()
}

fn circle_circle(p: &ArcOn, q: &ArcOn) -> Vec<P> {
    let d = dist(p.c, q.c);
    if d < TOL {
        return Vec::new();
    }
    let a = (p.r * p.r - q.r * q.r + d * d) / (2.0 * d);
    let h2 = p.r * p.r - a * a;
    let u = unit(sub(q.c, p.c));
    let base = add_scaled(p.c, u, a);
    if h2 < 0.0 {
        return if (p.r + q.r - d).abs() < TOL || (d - (p.r - q.r).abs()).abs() < TOL {
            vec![base]
        } else {
            Vec::new()
        };
    }
    let h = h2.sqrt();
    let n = [-u[1], u[0]];
    vec![add_scaled(base, n, h), add_scaled(base, n, -h)]
}

/// Whether `p` is inside the closed contour `c`, by the even-odd rule: inside its chord
/// polygon, toggled once for each arc's segment (the part of its disc between the arc and
/// its chord) that holds `p`.
fn contains(c: &[Seg], p: P) -> bool {
    let mut inside = false;
    for s in c {
        let (a, b) = (s.a, s.b);
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x = a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
            if p[0] < x {
                inside = !inside;
            }
        }
        if let Some(arc) = &s.arc
            && dist(p, arc.c) < arc.r
        {
            let chord = sub(b, a);
            let side = |q: P| cross(chord, sub(q, a));
            if side(p) * side(s.at(0.5)) > 0.0 {
                inside = !inside;
            }
        }
    }
    inside
}

/// Joins the kept pieces into closed loops and sorts them into outer loops and holes.
fn loops(pieces: Vec<Seg>) -> Result<Vec<Region>, String> {
    let mut nodes = Nodes::default();
    let ends: Vec<(usize, usize)> = pieces
        .iter()
        .map(|s| (nodes.id(s.a), nodes.id(s.b)))
        .collect();
    let mut from: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, &(start, _)) in ends.iter().enumerate() {
        from.entry(start).or_default().push(i);
    }
    // Two contours that share an edge each keep it: keep one.
    let mut used = vec![false; pieces.len()];
    let mut by_ends: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
    for (i, e) in ends.iter().enumerate() {
        let twins = by_ends.entry(*e).or_default();
        if twins.iter().any(|&j| same_path(&pieces[i], &pieces[j])) {
            used[i] = true;
        } else {
            twins.push(i);
        }
    }
    let mut closed: Vec<Vec<Seg>> = Vec::new();
    for first in 0..pieces.len() {
        if used[first] {
            continue;
        }
        used[first] = true;
        let mut run = vec![pieces[first]];
        let mut at = first;
        loop {
            let end = ends[at].1;
            if end == ends[first].0 {
                break;
            }
            let incoming = pieces[at].tangent(1.0);
            let next = from
                .get(&end)
                .into_iter()
                .flatten()
                .copied()
                .filter(|&j| !used[j])
                .max_by(|&x, &y| {
                    turn(incoming, pieces[x].tangent(0.0))
                        .total_cmp(&turn(incoming, pieces[y].tangent(0.0)))
                });
            let Some(next) = next else {
                return Err(format!(
                    "the board's edges do not close up near ({:.4} mm, {:.4} mm)",
                    pieces[at].b[0], pieces[at].b[1]
                ));
            };
            used[next] = true;
            // Snap the joint so the loop's ends meet exactly.
            let joint = pieces[at].b;
            let mut piece = pieces[next];
            piece.a = joint;
            run.push(piece);
            at = next;
        }
        let start = run[0].a;
        if let Some(last) = run.last_mut() {
            last.b = start;
        }
        closed.push(run);
    }
    let area = |l: &Vec<Seg>| l.iter().map(Seg::twice_area).sum::<f64>() / 2.0;
    let (outers, holes): (Vec<_>, Vec<_>) = closed
        .into_iter()
        .map(|l| (area(&l), l))
        .filter(|(a, _)| a.abs() > 1e-9)
        .partition(|(a, _)| *a > 0.0);
    let mut regions: Vec<(f64, Region)> = outers
        .into_iter()
        .map(|(a, outer)| {
            (
                a,
                Region {
                    outer,
                    holes: Vec::new(),
                },
            )
        })
        .collect();
    for (_, hole) in holes {
        let probe = hole[0].at(0.5);
        let owner = regions
            .iter_mut()
            .filter(|(_, r)| contains(&r.outer, probe))
            .min_by(|x, y| x.0.total_cmp(&y.0));
        if let Some((_, region)) = owner {
            region.holes.push(hole);
        }
    }
    Ok(regions.into_iter().map(|(_, r)| r).collect())
}

/// Whether two pieces with the same ends run the same way along the same path.
fn same_path(s: &Seg, o: &Seg) -> bool {
    dist(s.at(0.5), o.at(0.5)) < TOL
}

/// Points within `TOL` of each other share one id.
#[derive(Default)]
struct Nodes {
    cells: HashMap<(i64, i64), Vec<(P, usize)>>,
    next: usize,
}

impl Nodes {
    fn id(&mut self, p: P) -> usize {
        let cell = |x: f64| (x / (4.0 * TOL)).floor() as i64;
        let (cx, cy) = (cell(p[0]), cell(p[1]));
        for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(found) = self.cells.get(&(cx + dx, cy + dy))
                    && let Some(&(_, id)) = found.iter().find(|(q, _)| dist(*q, p) < TOL)
                {
                    return id;
                }
            }
        }
        let id = self.next;
        self.next += 1;
        self.cells.entry((cx, cy)).or_default().push((p, id));
        id
    }
}

/// The signed angle from direction `d` to `e`, counter-clockwise positive.
fn turn(d: P, e: P) -> f64 {
    cross(d, e).atan2(dot(d, e))
}

fn bounds(c: &[Seg]) -> [f64; 4] {
    c.iter().map(Seg::bounds).fold(
        [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ],
        |a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        },
    )
}

fn angle(c: P, p: P) -> f64 {
    (p[1] - c[1]).atan2(p[0] - c[0])
}

fn on_circle(arc: &ArcOn, a: f64) -> P {
    let (s, c) = a.sin_cos();
    [arc.c[0] + arc.r * c, arc.c[1] + arc.r * s]
}

/// `a` turned into `(0, 2π]`.
fn positive(a: f64) -> f64 {
    let a = a.rem_euclid(TAU);
    if a < 1e-12 { TAU } else { a }
}

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross(a: P, b: P) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn dist(a: P, b: P) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn unit(a: P) -> P {
    let l = a[0].hypot(a[1]);
    [a[0] / l, a[1] / l]
}

fn lerp(a: P, b: P, t: f64) -> P {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

fn add_scaled(a: P, d: P, t: f64) -> P {
    [a[0] + d[0] * t, a[1] + d[1] * t]
}
