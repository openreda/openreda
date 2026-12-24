//! No face meets itself or another but along an edge or at a corner they share.

use super::curve::{inner, size};
use super::face::{Cell, Cut, Face, Side, State, hull};
use super::{Found, Free, place};
use crate::brep::curve::{V, add, distance, length, sub, times, unit};
use crate::issue::Code;
use crate::rigid::{cross, dot};

/// How many pairs of cells two faces may take.
const STEPS: usize = 400_000;

/// Two faces, or one twice, and what they share.
struct Pair<'a> {
    solid: &'a Free,
    a: &'a Cut<'a>,
    b: &'a Cut<'a>,
    same: bool,
    edges: Vec<usize>,
    vertices: Vec<usize>,
}

/// What is known of two faces.
enum Apart {
    Yes,
    /// They meet here.
    No(V),
    /// It can't be told near here.
    Unknown(V),
}

/// An edge as one of its faces leaves it, over a stretch.
struct Leaving {
    from: f64,
    to: f64,
    /// The way into the face, and how far it can turn.
    into: (V, V),
}

pub(super) fn faces(solid: &Free, names: &[String], found: &mut Found) {
    let tolerance = solid.tolerance;
    for (i, p) in solid.vertices.iter().enumerate() {
        let near = |j: &usize| distance(*p, solid.vertices[*j]) <= 2.0 * tolerance;
        if let Some(j) = (0..i).find(near) {
            let at = format!("/vertices/{i}");
            if distance(*p, solid.vertices[j]) <= tolerance {
                let why = format!("it meets /vertices/{j} at {}", place(*p));
                found.wrong(Code::GeometryContact, at, why);
            } else {
                let why = format!("it is where /vertices/{j} is, to within the tolerance");
                found.open(at, why);
            }
        }
    }
    if !found.is_clean() {
        return;
    }
    let cuts: Vec<Cut<'_>> = solid.faces.iter().map(Cut::new).collect();
    let spans: Vec<[V; 2]> = cuts.iter().map(span_of).collect();
    let edges: Vec<Vec<usize>> = solid.faces.iter().map(Face::edges).collect();
    let corners: Vec<Vec<usize>> = (solid.faces.iter())
        .map(|f| f.vertices(&solid.edges))
        .collect();
    for i in 0..cuts.len() {
        for j in i..cuts.len() {
            if !crate::brep::curve::boxes_meet(&spans[i], &spans[j], tolerance) {
                continue;
            }
            let both = |x: &[usize], y: &[usize]| -> Vec<usize> {
                x.iter().copied().filter(|v| y.contains(v)).collect()
            };
            let pair = Pair {
                solid,
                a: &cuts[i],
                b: &cuts[j],
                same: i == j,
                edges: both(&edges[i], &edges[j]),
                vertices: both(&corners[i], &corners[j]),
            };
            let other = if i == j { "itself" } else { &names[j] };
            match pair.apart() {
                Apart::Yes => {}
                Apart::No(p) => {
                    let why = format!("the face meets {other} at {}", place(p));
                    found.wrong(Code::GeometryContact, names[i].clone(), why);
                }
                Apart::Unknown(p) => {
                    let why = format!(
                        "REDA can't prove the face apart from {other} near {}",
                        place(p)
                    );
                    found.open(names[i].clone(), why);
                }
            }
            if found.wrong.len() + found.open.len() >= 8 {
                return;
            }
        }
    }
}

/// A box round a face, from its first few cells.
fn span_of(cut: &Cut<'_>) -> [V; 2] {
    let mut open = vec![(0, 0)];
    let mut out = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
    while let Some((i, depth)) = open.pop() {
        if cut.cell(i).state == State::Out {
            continue;
        }
        if depth < 6 {
            open.extend(cut.halves(i).map(|k| (k, depth + 1)));
            continue;
        }
        let cell = cut.cell(i);
        for k in 0..3 {
            let mut n = [0.0; 3];
            n[k] = 1.0;
            let r = cell.half(n);
            out[0][k] = out[0][k].min(cell.mid.at[k] - r);
            out[1][k] = out[1][k].max(cell.mid.at[k] + r);
        }
    }
    out
}

impl Pair<'_> {
    /// How near counts as meeting.
    fn gap(&self) -> f64 {
        match self.vertices.is_empty() {
            true => self.solid.tolerance,
            false => self.solid.room().gap,
        }
    }

    fn apart(&self) -> Apart {
        let gap = self.gap();
        let mut open = vec![(0usize, 0usize)];
        let mut steps = 0;
        let whole = self.a.cell(0).radius().min(self.b.cell(0).radius());
        while let Some((i, j)) = open.pop() {
            let (a, b) = (self.a.cell(i), self.b.cell(j));
            if a.state == State::Out || b.state == State::Out {
                continue;
            }
            if self.same && i == j {
                if self.a.face.slopes(&a.part).is_some_and(|s| s.is_single())
                    || self.is_corner(&a, &a)
                {
                    continue;
                }
            } else if a.is_apart(&b, gap)
                || (self.same && self.is_one(&a, &b))
                || self.is_edge(i, &a, j, &b)
                || self.is_corner(&a, &b)
            {
                continue;
            }
            steps += 1;
            let small = a.radius().max(b.radius()) < whole / 8.0;
            if (small && steps % 16 == 0 || steps % 1024 == 0)
                && !(self.same && i == j)
                && let Some(p) = self.meeting(&a, &b)
            {
                return Apart::No(p);
            }
            let spent = steps > STEPS || self.a.is_spent() || self.b.is_spent();
            if spent || a.radius().max(b.radius()) < gap / 16.0 {
                return self
                    .meeting(&a, &b)
                    .map_or(Apart::Unknown(a.mid.at), Apart::No);
            }
            let first = a.radius() >= b.radius();
            drop((a, b));
            if self.same && i == j {
                let [l, r] = self.a.halves(i);
                open.extend([(l, l), (r, r), (l, r)]);
            } else if first {
                open.extend(self.a.halves(i).map(|k| (k, j)));
            } else {
                open.extend(self.b.halves(j).map(|k| (i, k)));
            }
        }
        Apart::Yes
    }

    /// Whether two cells of one face lie in one stretch that can't come back to itself.
    fn is_one(&self, a: &Cell, b: &Cell) -> bool {
        (self.a.face.slopes(&hull(&a.part, &b.part))).is_some_and(|s| s.is_single())
    }

    /// Whether both cells lie so near a shared corner that they may meet there.
    fn is_corner(&self, a: &Cell, b: &Cell) -> bool {
        let room = self.solid.room().room;
        let within = |c: &Cell, v: V| distance(c.mid.at, v) + c.radius() <= room;
        (self.vertices.iter()).any(|v| {
            let v = self.solid.vertices[*v];
            within(a, v) && within(b, v)
        })
    }

    /// Whether the two cells meet nowhere but at the edge both faces have there: the ways
    /// into the faces lead away from each other, whatever step along the edge lies between.
    fn is_edge(&self, i: usize, a: &Cell, j: usize, b: &Cell) -> bool {
        let (State::Edge(sa), State::Edge(sb)) = (a.state, b.state) else {
            return false;
        };
        let (fa, fb) = (self.a.face, self.b.face);
        let edge = fa.sides[sa].edge;
        if fb.sides[sb].edge != edge || (self.same && sa == sb) {
            return false;
        }
        let Some((curve, _)) = &self.solid.edges[edge].curve else {
            return false;
        };
        let stretch = |cut: &Cut<'_>, k: usize| cut.stretch(k);
        let (Some(ta), Some(tb)) = (stretch(self.a, i), stretch(self.b, j)) else {
            return false;
        };
        let (from, to) = (ta[0].min(tb[0]), ta[1].max(tb[1]));
        let along = curve.slope(from, to).0;
        let Some(a) = leaving(fa, a, &fa.sides[sa], along, ta) else {
            return false;
        };
        let Some(b) = leaving(fb, b, &fb.sides[sb], along, tb) else {
            return false;
        };
        let (from, to) = (a.from.min(b.from), a.to.max(b.to));
        let (tangent, off) = curve.slope(from, to);
        let (Some(da), Some(db), Some(t)) = (unit(a.into.0), unit(b.into.0), unit(tangent)) else {
            return false;
        };
        let Some(g) = unit(sub(da, db)) else {
            return false;
        };
        let blur = |n: V, by: V| (0..3).map(|k| n[k].abs() * by[k]).sum::<f64>();
        // `g` tells the two ways in apart; a step along the edge moves it by no more than
        // `lean` for each step it moves `t`.
        let ahead = dot(t, tangent) - blur(t, off);
        if ahead <= 0.0 {
            return false;
        }
        let lean = (dot(g, tangent).abs() + blur(g, off)) / ahead;
        let norm = lean.hypot(1.0);
        let least = |(into, turn): (V, V), sign: f64| {
            let toward = sign * dot(g, into) - blur(g, turn);
            let aside = dot(t, into).abs() + blur(t, turn);
            (toward - lean * aside) / (length(into) + length(turn))
        };
        let c = least(a.into, 1.0).min(least(b.into, -1.0)) / norm;
        let room = self.solid.room();
        c * room.room >= room.slack
    }

    /// A point of both faces, away from all they share, if one is near these cells.
    fn meeting(&self, a: &Cell, b: &Cell) -> Option<V> {
        let (fa, fb) = (self.a.face, self.b.face);
        let (mut p, mut q) = (a.middle(), b.middle());
        let slack = |c: &Cell| [2.0 * c.h[0], 2.0 * c.h[1]];
        let (ha, hb) = (slack(a), slack(b));
        for _ in 0..12 {
            let (x, y) = (fa.surface.jet(p[0], p[1]), fb.surface.jet(q[0], q[1]));
            let f = sub(x.at, y.at);
            if length(f) <= 1e-4 {
                break;
            }
            // The least step, seen in nm, that closes the gap between the tangent planes.
            let columns = [x.u, x.v, times(y.u, -1.0), times(y.v, -1.0)];
            let weigh = columns.map(|c| 1.0 / dot(c, c).max(1e-30));
            let mut m = [[0.0; 3]; 3];
            for (c, w) in columns.iter().zip(weigh) {
                for r in 0..3 {
                    for s in 0..3 {
                        m[r][s] += c[r] * c[s] * w;
                    }
                }
            }
            for (r, row) in m.iter_mut().enumerate() {
                row[r] += 1e-6;
            }
            let by = solve(m, f)?;
            let step = [0, 1, 2, 3].map(|k| -dot(columns[k], by) * weigh[k]);
            p = [p[0] + step[0], p[1] + step[1]];
            q = [q[0] + step[2], q[1] + step[3]];
            let strays = |p: [f64; 2], c: &Cell, h: [f64; 2]| {
                let m = c.middle();
                (0..2).any(|k| (p[k] - m[k]).abs() > h[k])
            };
            if strays(p, a, ha) || strays(q, b, hb) {
                return None;
            }
        }
        let (x, y) = (fa.surface.point(p), fb.surface.point(q));
        let inside = |f: &Face, p: [f64; 2]| f.winding(p).is_some_and(|w| w > 0);
        if distance(x, y) > self.gap() / 2.0 || !inside(fa, p) || !inside(fb, q) {
            return None;
        }
        let room = 2.0 * self.solid.room().room;
        if self.same {
            let off = [0, 1].map(|k| (p[k] - q[k]) * fa.scale[k]);
            if size(off) <= room {
                return None;
            }
        }
        let shared = (self.vertices.iter()).any(|v| distance(self.solid.vertices[*v], x) <= room)
            || (self.edges.iter()).any(|e| self.solid.edges[*e].is_near(x, room));
        (!shared).then_some(x)
    }
}

/// How `side` of `face` leaves its edge into the part of the cell inside it, when every
/// point there is reached by going one way from the side.
fn leaving(face: &Face, cell: &Cell, side: &Side, along: V, near: [f64; 2]) -> Option<Leaving> {
    let sign = if side.forward { 1.0 } else { -1.0 };
    let jet = &cell.mid;
    // The face lies to the left of its loop.
    let into = unit(cross(jet.normal(), times(along, sign)))?;
    let (uu, uv, vv) = (dot(jet.u, jet.u), dot(jet.u, jet.v), dot(jet.v, jet.v));
    let square = uu * vv - uv * uv;
    if square <= 0.0 {
        return None;
    }
    let (du, dv) = (dot(into, jet.u), dot(into, jet.v));
    let w = [(du * vv - dv * uv) / square, (dv * uu - du * uv) / square];
    // How far across `w` a place is; it must rise all along the side.
    let across = |p: [f64; 2]| sign * (p[0] * w[1] - p[1] * w[0]);
    let half = w[1].abs() * cell.h[0] + w[0].abs() * cell.h[1];
    let middle = across(cell.middle());
    let hit = |target: f64| {
        let mut t = (near[0] + near[1]) / 2.0;
        for _ in 0..12 {
            let (p, d) = side.flat.at(t);
            let rate = across(d);
            if rate <= 0.0 {
                return None;
            }
            let next = (t + (target - across(p)) / rate).clamp(side.from, side.to);
            if next == t {
                break;
            }
            t = next;
        }
        Some(t)
    };
    let (from, to) = (hit(middle - half * 1.001)?, hit(middle + half * 1.001)?);
    if from >= to
        || across(side.flat.point(from)) > middle - half
        || across(side.flat.point(to)) < middle + half
    {
        return None;
    }
    let (from, to) = (from.min(near[0]), to.max(near[1]));
    let (d, off) = side.flat.slope(from, to);
    if across(d) - (off[0] * w[1].abs() + off[1] * w[0].abs()) <= 0.0 {
        return None;
    }
    let slopes = face.slopes(&hull(&cell.part, &side.flat.boxed(from, to)))?;
    Some(Leaving {
        from,
        to,
        into: slopes.along(w),
    })
}

impl super::Edge {
    /// Whether it comes within `room` of `p`.
    pub fn is_near(&self, p: V, room: f64) -> bool {
        let Some((curve, [from, to])) = &self.curve else {
            return false;
        };
        let mut open: Vec<_> = (curve.within(*from, *to))
            .map(|(piece, a, b)| (piece, a, b, 0))
            .collect();
        while let Some((piece, a, b, depth)) = open.pop() {
            let fat = piece.fat(a, b, 0.0);
            let off = sub(p, fat.at);
            let along = inner(off, fat.step) / inner(fat.step, fat.step).max(1e-30);
            let nearest = add(fat.at, times(fat.step, along.clamp(-1.0, 1.0)));
            let clear = distance(p, nearest) - size(fat.stray);
            if clear > room {
                continue;
            }
            if distance(p, nearest) + size(fat.stray) <= room || depth == 40 {
                return true;
            }
            let middle = (a + b) / 2.0;
            open.extend([(piece, a, middle, depth + 1), (piece, middle, b, depth + 1)]);
        }
        false
    }
}

/// The `x` for which `m x = f`.
pub(super) fn solve(m: [[f64; 3]; 3], f: V) -> Option<V> {
    let columns = [0, 1, 2].map(|c| [m[0][c], m[1][c], m[2][c]]);
    let whole = dot(columns[0], cross(columns[1], columns[2]));
    if whole == 0.0 || !whole.is_finite() {
        return None;
    }
    Some([
        dot(f, cross(columns[1], columns[2])) / whole,
        dot(columns[0], cross(f, columns[2])) / whole,
        dot(columns[0], cross(columns[1], f)) / whole,
    ])
}
