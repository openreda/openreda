//! Measuring solids of any faces: how far they reach, their volume, and the least
//! distance between two of them. Each answer is an interval that surely holds the truth.
//!
//! What is nearest or furthest is a corner, or a place along an edge where the edge runs
//! square to the direction asked about, or one within a face where the face does. So a
//! part of an edge or a face is let go as soon as it can hold no such place, and only
//! what surrounds the answer is cut finely.

use std::collections::BinaryHeap;

use super::Free;
use super::curve::Piece;
use super::face::{Cut, Face, Side, State};
use super::placed::Affine;
use crate::brep::curve::{V, add, length, span, sub, times};
use crate::rigid::{cross, dot};

/// How finely a reach is pinned down, in nm.
pub(super) const FINE: f64 = 1e-4;

/// How finely the distance of a point is pinned down, in nm.
const NEAR: f64 = 1e-3;

/// How many parts a question may take before it is answered with a wider interval.
pub(super) const PARTS: usize = 300_000;

/// How many steps lead to the nearest point near by; each leaves about a tenth or less.
const STEPS: usize = 6;

/// A part of a solid's surface: a corner, a stretch of an edge or a cell of a face, as
/// a flat piece round its middle.
#[derive(Clone, Copy)]
pub(super) struct Bit<'a> {
    pub(super) at: V,
    /// Half its size along each of its parameters.
    pub(super) ways: [V; 2],
    /// How far a point strays from the flat piece, along the solid's own axes.
    stray: V,
    /// How far each of `ways` turns over it, the same way.
    turn: [V; 2],
    /// What placed it. Turned with it, the boxes above would grow, and two curved walls
    /// side by side would only be known to be apart once cut to dust.
    by: Option<&'a Affine>,
    pub(super) source: Source<'a>,
}

#[derive(Clone, Copy)]
pub(super) enum Source<'a> {
    Corner,
    Edge(&'a Piece<3>, f64, f64),
    /// A cell of the face with this number.
    Cell(usize, usize),
    /// A flat triangle.
    Facet([V; 3]),
}

/// The place of a triangle nearest to `p`.
fn on_facet([a, b, c]: [V; 3], p: V) -> V {
    let along = |a: V, b: V| {
        let way = sub(b, a);
        let long = dot(way, way);
        let t = match long > 0.0 {
            true => (dot(sub(p, a), way) / long).clamp(0.0, 1.0),
            false => 0.0,
        };
        add(a, times(way, t))
    };
    let n = cross(sub(b, a), sub(c, a));
    let long = dot(n, n);
    if long > 0.0 {
        let left = |a: V, b: V| dot(cross(sub(b, a), sub(p, a)), n) >= 0.0;
        if left(a, b) && left(b, c) && left(c, a) {
            return sub(p, times(n, dot(sub(p, a), n) / long));
        }
    }
    let far = |q: &V| dot(sub(*q, p), sub(*q, p));
    let rims = [along(a, b), along(b, c), along(c, a)];
    (rims.into_iter())
        .min_by(|q, r| far(q).total_cmp(&far(r)))
        .unwrap_or(a)
}

impl<'a> Bit<'a> {
    pub(super) fn half(&self, n: V) -> f64 {
        dot(self.ways[0], n).abs() + dot(self.ways[1], n).abs() + self.sway(n)
    }

    /// How far a box along the solid's own axes, `size` from its middle, reaches along `n`.
    fn blur(&self, n: V, size: V) -> f64 {
        let own = self.by.map_or(n, |by| by.seen(n));
        (0..3).map(|i| own[i].abs() * size[i]).sum()
    }

    /// The box as placed that holds such a box.
    fn around(&self, size: V) -> V {
        match self.by {
            Some(by) => (by.matrix).map(|row| (0..3).map(|k| row[k].abs() * size[k]).sum::<f64>()),
            None => size,
        }
    }

    /// How far the rest may be off the flat piece, along `n`.
    pub(super) fn sway(&self, n: V) -> f64 {
        self.blur(n, self.stray)
    }

    pub(super) fn radius(&self) -> f64 {
        length(self.ways[0]) + length(self.ways[1]) + length(self.around(self.stray))
    }

    fn dimensions(&self) -> usize {
        match self.source {
            Source::Corner => 0,
            Source::Edge(..) => 1,
            Source::Cell(..) | Source::Facet(_) => 2,
        }
    }

    /// Whether some place on it may be square to a direction within `off` of `n` in
    /// every component.
    fn may_face(&self, n: V, off: V) -> bool {
        // What is nearest of a triangle may be on its rim.
        if matches!(self.source, Source::Facet(_)) {
            return true;
        }
        (0..self.dimensions()).all(|k| {
            let way = self.ways[k];
            let turn = self.around(self.turn[k]);
            let most = self.blur(n, self.turn[k])
                + (0..3)
                    .map(|i| off[i] * (way[i].abs() + turn[i]))
                    .sum::<f64>();
            dot(way, n).abs() <= most + 1e-12 * length(way) * length(n)
        })
    }

    /// It where `by` places what isn't placed yet.
    pub(super) fn placed(&self, by: Option<&'a Affine>) -> Self {
        let Some(by) = by else {
            return *self;
        };
        Bit {
            at: by.apply(self.at),
            ways: self.ways.map(|v| by.apply_vector(v)),
            by: Some(by),
            ..*self
        }
    }
}

/// A solid's parts, cut as finely as was asked.
pub(super) struct Parts<'a> {
    solid: &'a Free,
    pub(super) cuts: Vec<Cut<'a>>,
}

impl<'a> Parts<'a> {
    pub(super) fn new(solid: &'a Free) -> Parts<'a> {
        Parts {
            solid,
            cuts: solid.faces.iter().map(Cut::new).collect(),
        }
    }

    pub(super) fn corner(at: V) -> Bit<'a> {
        Bit {
            at,
            ways: [[0.0; 3]; 2],
            stray: [0.0; 3],
            turn: [[0.0; 3]; 2],
            by: None,
            source: Source::Corner,
        }
    }

    /// The parallelogram on two sides of a triangle, whose middle is on the third.
    pub(super) fn facet([a, b, c]: [V; 3]) -> Bit<'a> {
        Bit {
            at: times(add(b, c), 0.5),
            ways: [times(sub(b, a), 0.5), times(sub(c, a), 0.5)],
            stray: [0.0; 3],
            turn: [[0.0; 3]; 2],
            by: None,
            source: Source::Facet([a, b, c]),
        }
    }

    fn stretch(piece: &'a Piece<3>, from: f64, to: f64) -> Bit<'a> {
        let fat = piece.fat(from, to, 1e-7);
        let h = (to - from) / 2.0;
        Bit {
            at: fat.at,
            ways: [fat.step, [0.0; 3]],
            stray: fat.stray,
            turn: [piece.bend.map(|b| b * h * h), [0.0; 3]],
            by: None,
            source: Source::Edge(piece, from, to),
        }
    }

    /// `None` for a cell with nothing of the face in it.
    fn cell(&self, face: usize, i: usize) -> Option<Bit<'a>> {
        let cut = &self.cuts[face];
        let cell = cut.cell(i);
        if cell.state == State::Out {
            return None;
        }
        let limits = cut.face.surface.limits(&cell.part);
        let turn = |k: usize| {
            let mut w = [0.0; 2];
            w[k] = 1.0;
            limits.sway(cell.h, w).map(|v| v * cell.h[k])
        };
        Some(Bit {
            at: cell.mid.at,
            ways: [times(cell.mid.u, cell.h[0]), times(cell.mid.v, cell.h[1])],
            stray: cell.stray,
            turn: [turn(0), turn(1)],
            by: None,
            source: Source::Cell(face, i),
        })
    }

    pub(super) fn all(&self) -> Vec<Bit<'a>> {
        let mut out: Vec<Bit<'a>> = (self.solid.vertices.iter())
            .map(|v| Parts::corner(*v))
            .collect();
        for edge in &self.solid.edges {
            if let Some((curve, [from, to])) = &edge.curve {
                out.extend((curve.within(*from, *to)).map(|(p, a, b)| Parts::stretch(p, a, b)));
            }
        }
        for face in 0..self.cuts.len() {
            // A surface's own pieces first: across them no bound holds.
            let mut open = vec![0];
            while let Some(i) = open.pop() {
                let part = self.cuts[face].cell(i).part;
                let surface = &self.cuts[face].face.surface;
                if (0..2).any(|k| !surface.breaks(k, part[0][k], part[1][k]).is_empty()) {
                    open.extend(self.cuts[face].halves(i));
                } else {
                    out.extend(self.cell(face, i));
                }
            }
        }
        out
    }

    /// The two halves of a part, cut so that how far it reaches along `n` is told best, or
    /// across its longer way.
    pub(super) fn halves(&self, bit: &Bit<'a>, n: Option<V>) -> Vec<Bit<'a>> {
        match bit.source {
            Source::Corner => Vec::new(),
            Source::Edge(piece, from, to) => {
                let middle = (from + to) / 2.0;
                vec![
                    Parts::stretch(piece, from, middle),
                    Parts::stretch(piece, middle, to),
                ]
            }
            Source::Cell(face, i) => (match n {
                Some(n) => self.cuts[face].halves_seen(i, n),
                None => self.cuts[face].halves(i),
            }
            .into_iter())
            .filter_map(|k| self.cell(face, k))
            .collect(),
            Source::Facet([a, b, c]) => {
                // Across its longest side.
                let long = |p: V, q: V| dot(sub(p, q), sub(p, q));
                let (ab, bc, ca) = (long(a, b), long(b, c), long(c, a));
                let [a, b, c] = match (bc >= ab && bc >= ca, ab >= ca) {
                    (true, _) => [a, b, c],
                    (_, true) => [c, a, b],
                    _ => [b, c, a],
                };
                let middle = times(add(b, c), 0.5);
                vec![Parts::facet([a, b, middle]), Parts::facet([a, middle, c])]
            }
        }
    }

    /// Whether the middle of the part is a point of the solid's surface.
    pub(super) fn is_real(&self, bit: &Bit<'a>) -> bool {
        match bit.source {
            Source::Corner | Source::Edge(..) | Source::Facet(_) => true,
            Source::Cell(face, i) => {
                let cell = self.cuts[face].cell(i);
                cell.state == State::In || self.cuts[face].face.holds(cell.middle())
            }
        }
    }

    /// Whether all of the part is of the solid's surface.
    pub(super) fn is_whole(&self, bit: &Bit<'a>) -> bool {
        match bit.source {
            Source::Cell(face, i) => self.cuts[face].cell(i).state == State::In,
            _ => true,
        }
    }

    /// The point of the surface nearest to `target` that a few steps from the middle of
    /// `bit` lead to, when they stay on it. As good as any other point of it to say how far
    /// something is at most, and mostly the nearest there is.
    fn slid(&self, bit: &Bit<'a>, by: Option<&Affine>, target: V) -> Option<V> {
        let wanted = by.map_or(target, |by| by.undo(target));
        let at = match bit.source {
            Source::Corner => return Some(bit.at),
            Source::Facet(corners) => on_facet(corners, wanted),
            Source::Edge(piece, from, to) => {
                let mut t = (from + to) / 2.0;
                for _ in 0..STEPS {
                    let (at, way) = piece.at(t);
                    let long = dot(way, way);
                    if long == 0.0 {
                        break;
                    }
                    t = (t + dot(sub(wanted, at), way) / long).clamp(from, to);
                }
                piece.at(t).0
            }
            Source::Cell(face, i) => {
                let cut = &self.cuts[face];
                let (face, part) = (cut.face, cut.cell(i).part);
                let mut uv = [0, 1].map(|k| (part[0][k] + part[1][k]) / 2.0);
                for _ in 0..STEPS {
                    let jet = face.surface.jet(uv[0], uv[1]);
                    let off = sub(wanted, jet.at);
                    let (a, b, c) = (dot(jet.u, jet.u), dot(jet.u, jet.v), dot(jet.v, jet.v));
                    let (p, q) = (dot(off, jet.u), dot(off, jet.v));
                    let area = a * c - b * b;
                    if area <= 1e-12 * a * c {
                        break;
                    }
                    let step = [(p * c - q * b) / area, (q * a - p * b) / area];
                    uv = [0, 1].map(|k| (uv[k] + step[k]).clamp(part[0][k], part[1][k]));
                }
                if !face.holds(uv) {
                    return None;
                }
                face.surface.point(uv)
            }
        };
        Some(by.map_or(at, |by| by.apply(at)))
    }

    pub(super) fn is_spent(&self) -> bool {
        self.cuts.iter().any(Cut::is_spent)
    }
}

/// Something to look into, the most promising first.
pub(super) struct Open<T> {
    pub(super) rank: f64,
    pub(super) of: T,
}

impl<T> PartialEq for Open<T> {
    fn eq(&self, o: &Self) -> bool {
        self.rank == o.rank
    }
}
impl<T> Eq for Open<T> {}
impl<T> PartialOrd for Open<T> {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl<T> Ord for Open<T> {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.rank.total_cmp(&o.rank)
    }
}

/// The least distance between two solids: no less than `low`, and no more than `high`,
/// which is how far apart the two points are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Gap {
    pub low: f64,
    pub high: f64,
    pub points: [V; 2],
}

impl Free {
    /// No less and no more than the parts reach along `n`.
    pub(super) fn furthest<'a>(parts: &Parts<'a>, all: Vec<Bit<'a>>, n: V) -> [f64; 2] {
        let mut best = f64::NEG_INFINITY;
        let mut heap: BinaryHeap<Open<Bit<'a>>> = BinaryHeap::new();
        let offer = |bits: Vec<Bit<'a>>, best: &mut f64, heap: &mut BinaryHeap<_>| {
            for bit in bits {
                if !bit.may_face(n, [0.0; 3]) {
                    continue;
                }
                let middle = dot(bit.at, n);
                let most = middle + bit.half(n);
                if most <= *best {
                    continue;
                }
                if middle > *best && parts.is_real(&bit) {
                    *best = middle;
                }
                heap.push(Open {
                    rank: most,
                    of: bit,
                });
            }
        };
        offer(all, &mut best, &mut heap);
        let mut steps = 0;
        while let Some(top) = heap.pop() {
            steps += 1;
            if top.rank <= best + FINE || steps > PARTS || parts.is_spent() {
                return [best, top.rank.max(best)];
            }
            offer(parts.halves(&top.of, Some(n)), &mut best, &mut heap);
        }
        [best, best]
    }

    /// How far it reaches from its origin along the unit vector `n`: surely at least the
    /// first and at most the second.
    pub fn reach(&self, n: V) -> [f64; 2] {
        let parts = Parts::new(self);
        Free::furthest(&parts, parts.all(), n)
    }

    pub fn face_reach(&self, face: usize, n: V) -> [f64; 2] {
        let alone = self.alone(face);
        let parts = Parts::new(&alone);
        Free::furthest(&parts, parts.all(), n)
    }

    /// One face with its edges and corners, to be measured only.
    fn alone(&self, face: usize) -> Free {
        let own: &Face = &self.faces[face];
        Free {
            vertices: (own.vertices(&self.edges).iter())
                .map(|v| self.vertices[*v])
                .collect(),
            edges: own.edges().iter().map(|e| self.edges[*e].clone()).collect(),
            faces: vec![own.clone()],
            shells: 1,
            tolerance: self.tolerance,
            fine: self.fine,
            span: self.span,
        }
    }

    pub fn measure_span(&mut self) {
        self.span = span(|n| self.reach(n)[1]);
    }

    pub fn span(&self) -> [V; 2] {
        self.span
    }

    /// The volume of its material in nm³, to about ten digits.
    pub fn volume(&self) -> f64 {
        self.faces.iter().map(Face::volume).sum()
    }

    /// Whether face `face` has the material behind the side its surface naturally faces.
    pub fn faces_out(&self, face: usize) -> bool {
        let face = &self.faces[face];
        face.sign * face.surface.hand() > 0.0
    }

    /// How far `p` is from its surface, inside or out.
    pub fn distance(&self, p: V) -> f64 {
        Probe::new(self).distance(p)
    }
}

impl Free {
    /// From where to where a face's edges run in the surface's second parameter: at the
    /// corner itself where one is the lowest or the highest, else what surely holds them.
    pub fn face_height(&self, face: usize) -> [f64; 2] {
        let face = &self.faces[face];
        let corners = || face.sides.iter().flat_map(Side::corners).map(|c| c[1]);
        let [low, high] = [face.chart[0][1], face.chart[1][1]];
        let near = 1e-9 * (1.0 + low.abs().max(high.abs()));
        let at = |wanted: f64| {
            corners()
                .find(|v| (v - wanted).abs() <= near)
                .unwrap_or(wanted)
        };
        [at(low), at(high)]
    }
}

/// A solid's parts, kept as they are cut for one point after another.
pub(crate) struct Probe<'a> {
    parts: Parts<'a>,
    all: Vec<Bit<'a>>,
}

impl<'a> Probe<'a> {
    pub fn new(solid: &'a Free) -> Probe<'a> {
        let parts = Parts::new(solid);
        let all = parts.all();
        Probe { parts, all }
    }

    /// How far `p` is from the surface, to within [`NEAR`].
    pub fn distance(&self, p: V) -> f64 {
        if self.parts.is_spent() {
            return Probe::new(self.parts.solid).distance(p);
        }
        if let Some(near) = self.close_by(p) {
            return near;
        }
        let point = [Parts::corner(p)];
        let bits = (&self.all[..], &point[..]);
        nearest(&self.parts, None, bits, None, NEAR, f64::INFINITY).high
    }

    /// The distance of a point that is on the surface but for [`NEAR`], found without
    /// looking everywhere: from the parts whose middles are nearest, a few steps lead there.
    fn close_by(&self, p: V) -> Option<f64> {
        let mut starts = [(f64::INFINITY, 0); 4];
        for (i, bit) in self.all.iter().enumerate() {
            let off = sub(p, bit.at);
            let far = dot(off, off);
            if far < starts[3].0 {
                starts[3] = (far, i);
                starts.sort_by(|a, b| a.0.total_cmp(&b.0));
            }
        }
        (starts.iter().filter(|s| s.0.is_finite()))
            .filter_map(|(_, i)| self.parts.slid(&self.all[*i], None, p))
            .map(|at| length(sub(p, at)))
            .find(|far| *far <= NEAR)
    }
}

/// The least distance between the parts of `a` and those of the other solid, or a point,
/// all as placed: to within `fine` nm or until it is surely over `enough`.
pub(super) fn nearest<'a>(
    a: &Parts<'a>,
    at: Option<&'a Affine>,
    (first, second): (&[Bit<'a>], &[Bit<'a>]),
    other: Option<(&Parts<'a>, &'a Affine)>,
    fine: f64,
    enough: f64,
) -> Gap {
    let place = |bits: Vec<Bit<'a>>, by: Option<&'a Affine>| -> Vec<Bit<'a>> {
        bits.iter().map(|b| b.placed(by)).collect()
    };
    let mut best = Gap {
        low: 0.0,
        high: f64::INFINITY,
        points: [[0.0; 3]; 2],
    };
    // Each pair with the direction that holds it apart best.
    let mut heap: BinaryHeap<Open<(Bit<'a>, Bit<'a>, V)>> = BinaryHeap::new();
    let offer = |x: Bit<'a>, y: Bit<'a>, best: &mut Gap, heap: &mut BinaryHeap<_>| {
        let between = sub(y.at, x.at);
        let far = length(between);
        let round = far - x.radius() - y.radius();
        if round >= best.high {
            return;
        }
        let off = [0, 1, 2].map(|i| {
            let mut n = [0.0; 3];
            n[i] = 1.0;
            x.half(n) + y.half(n)
        });
        if !x.may_face(between, off) || !y.may_face(between, off) {
            return;
        }
        let (mut low, mut across) = (round.max(0.0), between);
        let [flat, level] = [&x, &y].map(|b| cross(b.ways[0], b.ways[1]));
        // The last four tell cells of the same plane apart.
        for n in [
            between,
            flat,
            level,
            cross(x.ways[0], y.ways[0]),
            cross(x.ways[0], flat),
            cross(x.ways[1], flat),
            cross(y.ways[0], level),
            cross(y.ways[1], level),
        ] {
            let long = length(n);
            if long > 0.0 {
                let apart = (dot(between, n).abs() - x.half(n) - y.half(n)) / long;
                if apart > low {
                    (low, across) = (apart, n);
                }
            }
        }
        if low >= best.high {
            return;
        }
        if far < best.high && a.is_real(&x) && other.is_none_or(|(b, _)| b.is_real(&y)) {
            (best.high, best.points) = (far, [x.at, y.at]);
            let mut points = [x.at, y.at];
            for _ in 0..STEPS {
                let Some(first) = a.slid(&x, at, points[1]) else {
                    break;
                };
                points[0] = first;
                if let Some((b, by)) = other {
                    let Some(second) = b.slid(&y, Some(by), first) else {
                        break;
                    };
                    points[1] = second;
                }
                let far = length(sub(points[1], points[0]));
                let gained = best.high - far;
                if gained > 0.0 {
                    (best.high, best.points) = (far, points);
                }
                if gained <= fine / 8.0 {
                    break;
                }
            }
        }
        heap.push(Open {
            rank: -low,
            of: (x, y, across),
        });
    };
    for x in first {
        for y in second {
            offer(*x, *y, &mut best, &mut heap);
        }
    }
    let mut steps = 0;
    while let Some(Open {
        rank,
        of: (x, y, across),
    }) = heap.pop()
    {
        steps += 1;
        best.low = (-rank).min(best.high);
        let spent = steps > PARTS || a.is_spent() || other.is_some_and(|(b, _)| b.is_spent());
        if best.high - best.low <= fine || best.low >= enough || spent {
            return best;
        }
        // Cutting what blurs the direction that holds them apart brings most, and along a
        // line where two walls run side by side no other cut says any more. When that is
        // not what is missing, or nothing holds them apart yet, both are cut small.
        let low = -rank;
        let blurred = (x.half(across) + y.half(across)) / length(across);
        let fine_now = low > 0.0 && blurred >= (best.high - low) / 4.0;
        let split_first = match (x.dimensions(), y.dimensions()) {
            (0, _) => false,
            (_, 0) => true,
            _ if fine_now => x.half(across) >= y.half(across),
            _ => x.radius() >= y.radius(),
        };
        let halves = |parts: &Parts<'a>, bit: &Bit<'a>, by: Option<&'a Affine>| {
            let seen = by.map_or(across, |by| by.seen(across));
            place(parts.halves(bit, fine_now.then_some(seen)), by)
        };
        if split_first {
            for half in halves(a, &x, at) {
                offer(half, y, &mut best, &mut heap);
            }
        } else if let Some((b, by)) = other {
            for half in halves(b, &y, Some(by)) {
                offer(x, half, &mut best, &mut heap);
            }
        }
    }
    best.low = best.high;
    best
}
