//! The route a corner-following pattern (trombone, sawtooth) lies along, in board
//! nanometres as `f64`: its straight and arc pieces in order, a point at any distance along
//! it, its offset rows, the outline band round it, a centreline drawn with cut corners, and
//! a check that a centreline never comes back on itself.
//!
//! An offset row is the route moved `d` to its left (right when negative): a straight
//! piece moves along its normal, an arc keeps its centre and changes its radius, and two
//! straights meet where their moved lines cross, so two rows `d` apart stay `d` apart round
//! every corner.

use reda_model::TrackGeometry;
use reda_model::geom::{Millideg, Nm, Point, Vertex};

pub(crate) type F = [f64; 2];

fn sub(a: F, b: F) -> F {
    [a[0] - b[0], a[1] - b[1]]
}

fn add(a: F, b: F) -> F {
    [a[0] + b[0], a[1] + b[1]]
}

fn scale(a: F, k: f64) -> F {
    [a[0] * k, a[1] * k]
}

fn dot(a: F, b: F) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross(a: F, b: F) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn len(a: F) -> f64 {
    a[0].hypot(a[1])
}

fn unit(a: F) -> F {
    let l = len(a).max(f64::MIN_POSITIVE);
    [a[0] / l, a[1] / l]
}

/// The left normal of a direction.
fn left(u: F) -> F {
    [-u[1], u[0]]
}

pub(crate) fn fp(p: Point) -> F {
    [p.x.0 as f64, p.y.0 as f64]
}

pub(crate) fn pt(p: F) -> Point {
    Point::new(Nm(p[0].round() as i64), Nm(p[1].round() as i64))
}

/// One piece of a route or a pattern's centreline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Seg {
    Line(F, F),
    /// About `c` of radius `r`, from angle `a0` sweeping `sweep` radians (counter-clockwise
    /// when positive). `md` is the sweep in millidegrees, kept exact for the copper.
    Arc {
        c: F,
        r: f64,
        a0: f64,
        sweep: f64,
        md: i64,
    },
}

impl Seg {
    /// A Track's centreline as a piece; `None` for an arc that is no arc.
    pub(crate) fn of(g: &TrackGeometry) -> Option<Seg> {
        match *g {
            TrackGeometry::Line { from, to } => Some(Seg::Line(fp(from), fp(to))),
            TrackGeometry::Arc { sweep, .. } => {
                let arc = g.arc()?;
                Some(Seg::Arc {
                    c: arc.centre,
                    r: arc.radius,
                    a0: arc.start,
                    sweep: arc.sweep,
                    md: sweep.0,
                })
            }
        }
    }

    pub(crate) fn start(&self) -> F {
        self.at(0.0)
    }

    pub(crate) fn end(&self) -> F {
        self.at(self.length())
    }

    pub(crate) fn length(&self) -> f64 {
        match *self {
            Seg::Line(a, b) => len(sub(b, a)),
            Seg::Arc { r, sweep, .. } => r * sweep.abs(),
        }
    }

    /// The point `t` along it from its start.
    pub(crate) fn at(&self, t: f64) -> F {
        match *self {
            Seg::Line(a, b) => {
                let l = len(sub(b, a));
                if l == 0.0 {
                    a
                } else {
                    add(a, scale(sub(b, a), t / l))
                }
            }
            Seg::Arc {
                c, r, a0, sweep, ..
            } => {
                let a = a0 + sweep.signum() * t / r;
                [c[0] + r * a.cos(), c[1] + r * a.sin()]
            }
        }
    }

    /// The unit direction of travel `t` along it.
    pub(crate) fn dir(&self, t: f64) -> F {
        match *self {
            Seg::Line(a, b) => unit(sub(b, a)),
            Seg::Arc { r, a0, sweep, .. } => {
                let a = a0 + sweep.signum() * t / r;
                let radial = [a.cos(), a.sin()];
                if sweep > 0.0 {
                    left(radial)
                } else {
                    scale(left(radial), -1.0)
                }
            }
        }
    }

    /// How far along it its point nearest `p` is.
    pub(crate) fn foot(&self, p: F) -> f64 {
        let l = self.length();
        match *self {
            Seg::Line(a, b) => dot(sub(p, a), unit(sub(b, a))).clamp(0.0, l),
            Seg::Arc {
                c, r, a0, sweep, ..
            } => {
                let d = sub(p, c);
                let turn = (d[1].atan2(d[0]) - a0) * sweep.signum();
                let t = turn.rem_euclid(std::f64::consts::TAU) * r;
                if t <= l {
                    return t;
                }
                // Off the arc's sector: the nearer end.
                let end = |t: f64| len(sub(p, self.at(t)));
                if end(0.0) <= end(l) { 0.0 } else { l }
            }
        }
    }

    /// How far `p` is from it.
    pub(crate) fn off(&self, p: F) -> f64 {
        len(sub(p, self.at(self.foot(p))))
    }

    /// The part from `t0` to `t1` along it.
    pub(crate) fn part(&self, t0: f64, t1: f64) -> Seg {
        match *self {
            Seg::Line(..) => Seg::Line(self.at(t0), self.at(t1)),
            Seg::Arc {
                c,
                r,
                a0,
                sweep,
                md,
                ..
            } => {
                let total = self.length();
                let k = if total == 0.0 { 0.0 } else { (t1 - t0) / total };
                Seg::Arc {
                    c,
                    r,
                    a0: a0 + sweep.signum() * t0 / r,
                    sweep: sweep * k,
                    md: (md as f64 * k).round() as i64,
                }
            }
        }
    }

    /// Run the other way.
    pub(crate) fn reversed(&self) -> Seg {
        match *self {
            Seg::Line(a, b) => Seg::Line(b, a),
            Seg::Arc {
                c,
                r,
                a0,
                sweep,
                md,
                ..
            } => Seg::Arc {
                c,
                r,
                a0: a0 + sweep,
                sweep: -sweep,
                md: -md,
            },
        }
    }

    /// Moved `d` to its left (a negative `d` to its right); `None` where an arc would
    /// shrink to nothing.
    fn offset(&self, d: f64) -> Option<Seg> {
        match *self {
            Seg::Line(a, b) => {
                let n = scale(left(unit(sub(b, a))), d);
                Some(Seg::Line(add(a, n), add(b, n)))
            }
            Seg::Arc {
                c,
                r,
                a0,
                sweep,
                md,
                ..
            } => {
                // A counter-clockwise arc has its centre on the left.
                let r = r - sweep.signum() * d;
                (r > 1.0).then_some(Seg::Arc {
                    c,
                    r,
                    a0,
                    sweep,
                    md,
                })
            }
        }
    }

    /// Points along it no further apart than `step` nm, ends included.
    fn points(&self, step: f64) -> Vec<F> {
        match self {
            Seg::Line(a, b) => vec![*a, *b],
            Seg::Arc { .. } => {
                let l = self.length();
                let n = (l / step).ceil().max(1.0) as usize;
                (0..=n).map(|i| self.at(l * i as f64 / n as f64)).collect()
            }
        }
    }

    /// As Track geometry, its ends rounded to the nanometre.
    pub(crate) fn geometry(&self) -> TrackGeometry {
        match *self {
            Seg::Line(a, b) => TrackGeometry::Line {
                from: pt(a),
                to: pt(b),
            },
            Seg::Arc { md, .. } => TrackGeometry::Arc {
                from: pt(self.start()),
                to: pt(self.end()),
                sweep: Millideg(md),
            },
        }
    }
}

/// A route stretch: its pieces in order of travel.
#[derive(Clone, Debug)]
pub(crate) struct Path {
    pub pieces: Vec<Seg>,
    /// Where each piece starts along the whole.
    starts: Vec<f64>,
    pub length: f64,
}

impl Path {
    pub(crate) fn new(pieces: Vec<Seg>) -> Path {
        let mut starts = Vec::with_capacity(pieces.len());
        let mut at = 0.0;
        for p in &pieces {
            starts.push(at);
            at += p.length();
        }
        Path {
            pieces,
            starts,
            length: at,
        }
    }

    /// The piece `s` falls in and how far into it.
    fn locate(&self, s: f64) -> (usize, f64) {
        let s = s.clamp(0.0, self.length);
        let i = self
            .starts
            .iter()
            .rposition(|start| *start <= s)
            .unwrap_or(0);
        // A point at a joint belongs to the piece that starts there, but the last point to
        // the last piece.
        (i, (s - self.starts[i]).min(self.pieces[i].length()))
    }

    /// The point `s` along the route.
    pub(crate) fn at(&self, s: f64) -> F {
        let (i, t) = self.locate(s);
        self.pieces[i].at(t)
    }

    /// The point `left` to the left of the route, `s` along it.
    pub(crate) fn beside(&self, s: f64, d: f64) -> F {
        let (i, t) = self.locate(s);
        add(self.pieces[i].at(t), scale(left(self.pieces[i].dir(t)), d))
    }

    /// How far along the route the point of it nearest `p` is, and how far left of it `p`
    /// lies (negative on the right).
    pub(crate) fn across(&self, p: F) -> (f64, f64) {
        let mut best = (f64::INFINITY, 0.0, 0.0);
        for (i, piece) in self.pieces.iter().enumerate() {
            let t = piece.foot(p);
            let away = sub(p, piece.at(t));
            let off = len(away);
            if off < best.0 {
                let side = cross(piece.dir(t), away);
                best = (off, self.starts[i] + t, off.copysign(side));
            }
        }
        (best.1, best.2)
    }

    /// Where piece `i` starts and ends along the route.
    pub(crate) fn span(&self, i: usize) -> (f64, f64) {
        (self.starts[i], self.starts[i] + self.pieces[i].length())
    }

    /// The route from `a` to `b` along it (`a` < `b`).
    pub(crate) fn between(&self, a: f64, b: f64) -> Vec<Seg> {
        let mut out = Vec::new();
        for (i, piece) in self.pieces.iter().enumerate() {
            let (s0, s1) = self.span(i);
            let (lo, hi) = (a.max(s0), b.min(s1));
            if hi - lo > 1e-6 {
                out.push(piece.part(lo - s0, hi - s0));
            }
        }
        out
    }

    /// The route from `a` to `b` moved `d` to its left, its straights meeting where their
    /// moved lines cross; `None` where it folds back on itself (a corner too tight for
    /// `d` on its inside) or an arc shrinks to nothing.
    pub(crate) fn row(&self, a: f64, b: f64, d: f64) -> Option<Vec<Seg>> {
        self.moved(a, b, d, false)
    }

    /// As [`Path::row`], but a straight at either end that the corner beside it would
    /// fold back is left out, so the row ends where the moved lines cross: the edge of a
    /// band over a stretch that ends just past a corner, on the corner's inside.
    fn edge(&self, d: f64) -> Option<Vec<Seg>> {
        self.moved(0.0, self.length, d, true)
    }

    fn moved(&self, a: f64, b: f64, d: f64, clip_ends: bool) -> Option<Vec<Seg>> {
        let pieces = self.between(a, b);
        if d == 0.0 {
            return Some(pieces);
        }
        // Each piece of the row, with the direction of the straight it was moved from.
        let mut out: Vec<(Seg, Option<F>)> = Vec::new();
        for piece in &pieces {
            let moved = piece.offset(d)?;
            let dir = match piece {
                Seg::Line(a, b) => Some(sub(*b, *a)),
                Seg::Arc { .. } => None,
            };
            let Some((prev, _)) = out.last_mut() else {
                out.push((moved, dir));
                continue;
            };
            match (*prev, moved) {
                (Seg::Line(p0, p1), Seg::Line(q0, q1)) => {
                    let (u, v) = (sub(p1, p0), sub(q1, q0));
                    let den = cross(u, v);
                    if den.abs() < 1e-9 * len(u) * len(v) {
                        // Straight on: the moved lines are one line.
                        out.push((Seg::Line(p1, q1), dir));
                        continue;
                    }
                    let k = cross(sub(q0, p0), v) / den;
                    let x = add(p0, scale(u, k));
                    *prev = Seg::Line(p0, x);
                    out.push((Seg::Line(x, q1), dir));
                }
                _ => {
                    let (end, start) = (prev.end(), moved.start());
                    if len(sub(end, start)) > 1.0 {
                        out.push((Seg::Line(end, start), None));
                    }
                    out.push((moved, dir));
                }
            }
        }
        let backwards = |(seg, dir): &(Seg, Option<F>)| matches!((seg, dir), (Seg::Line(a, b), Some(dir)) if dot(sub(*b, *a), *dir) <= 0.0);
        if clip_ends {
            while out.len() > 1 && out.last().is_some_and(backwards) {
                out.pop();
            }
            while out.len() > 1 && out.first().is_some_and(backwards) {
                out.remove(0);
            }
        }
        // Each moved straight still runs the way its piece did.
        for (seg, dir) in &out {
            if let (Seg::Line(a, b), Some(dir)) = (seg, dir)
                && dot(sub(*b, *a), *dir) <= 0.0
            {
                return None;
            }
        }
        let out: Vec<Seg> = out.into_iter().map(|(s, _)| s).collect();
        Some(out)
    }

    /// The band from `right` (negative, or zero) to `left` beside the route, as a closed
    /// polygon: its left edge forward, its right edge back. `None` where an edge folds
    /// back on itself between its ends; at an end it stops where it meets the corner.
    pub(crate) fn band(&self, left: f64, right: f64) -> Option<Vec<Vertex>> {
        let l = self.edge(left)?;
        let r = self.edge(right)?;
        let vertex = |s: &Seg| {
            let p = pt(s.start());
            Vertex {
                x: p.x,
                y: p.y,
                sweep: match s {
                    Seg::Line(..) => Millideg::ZERO,
                    Seg::Arc { md, .. } => Millideg(*md),
                },
            }
        };
        let mut out: Vec<Vertex> = l.iter().map(vertex).collect();
        let end = pt(l.last()?.end());
        out.push(Vertex {
            x: end.x,
            y: end.y,
            sweep: Millideg::ZERO,
        });
        out.extend(r.iter().rev().map(|s| vertex(&s.reversed())));
        let start = pt(r.first()?.start());
        out.push(Vertex {
            x: start.x,
            y: start.y,
            sweep: Millideg::ZERO,
        });
        out.dedup_by(|b, a| a.x == b.x && a.y == b.y && b.sweep == Millideg::ZERO);
        Some(out)
    }
}

/// One piece of a centreline to draw, and the cut asked for at the corner after it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Step {
    pub seg: Seg,
    pub cut: f64,
}

/// How a corner is cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cut {
    Straight,
    Arc,
}

/// Draws `steps` as Track geometry: each corner between two straights whose step asks
/// for a cut is cut that far back along both, by a straight or by an arc tangent to both.
/// A corner never takes more than its share of either straight it joins. Corners next to
/// an arc are left as they are.
pub(crate) fn draw(steps: &[Step], style: Cut) -> Vec<TrackGeometry> {
    let steps: Vec<Step> = steps
        .iter()
        .copied()
        .filter(|s| s.seg.length() > 0.5)
        .collect();
    let n = steps.len();
    // The cut at the corner after each step, 0 where none applies.
    let mut cut: Vec<f64> = (0..n)
        .map(|i| {
            let (Some(a), Some(b)) = (steps.get(i), steps.get(i + 1)) else {
                return 0.0;
            };
            match (a.seg, b.seg) {
                (Seg::Line(p0, p1), Seg::Line(q0, q1)) => {
                    let turn = cross(unit(sub(p1, p0)), unit(sub(q1, q0)));
                    let same = dot(sub(p1, p0), sub(q1, q0)) > 0.0;
                    if turn.abs() < 1e-9 && same {
                        0.0
                    } else {
                        a.cut.max(0.0)
                    }
                }
                _ => 0.0,
            }
        })
        .collect();
    // No straight gives more than its length to the cuts at its two ends.
    for i in 0..n {
        let before = if i > 0 { cut[i - 1] } else { 0.0 };
        let after = cut[i];
        let l = steps[i].seg.length();
        if before + after > l && before + after > 0.0 {
            let k = l / (before + after);
            if i > 0 {
                cut[i - 1] = cut[i - 1].min(before * k);
            }
            cut[i] = cut[i].min(after * k);
        }
    }
    let mut out = Vec::new();
    let Some(first) = steps.first() else {
        return out;
    };
    let mut at = pt(first.seg.start());
    let line_to = |out: &mut Vec<TrackGeometry>, at: &mut Point, to: Point| {
        if *at != to {
            out.push(TrackGeometry::Line { from: *at, to });
            *at = to;
        }
    };
    for (i, step) in steps.iter().enumerate() {
        match step.seg {
            Seg::Line(_, b) => {
                let c = cut[i];
                if c <= 0.0 {
                    line_to(&mut out, &mut at, pt(b));
                    continue;
                }
                let next = steps[i + 1].seg;
                let din = step.seg.dir(step.seg.length());
                let dout = next.dir(0.0);
                let a = pt(sub(b, scale(din, c)));
                let q = pt(add(next.start(), scale(dout, c)));
                line_to(&mut out, &mut at, a);
                if a == q {
                    continue;
                }
                match style {
                    Cut::Straight => line_to(&mut out, &mut at, q),
                    Cut::Arc => {
                        let turn = cross(din, dout).atan2(dot(din, dout));
                        let md = (turn.to_degrees() * 1000.0).round() as i64;
                        if md == 0 {
                            line_to(&mut out, &mut at, q);
                        } else {
                            out.push(TrackGeometry::Arc {
                                from: a,
                                to: q,
                                sweep: Millideg(md),
                            });
                            at = q;
                        }
                    }
                }
            }
            Seg::Arc { md, .. } => {
                let to = pt(step.seg.end());
                if at != to {
                    out.push(TrackGeometry::Arc {
                        from: at,
                        to,
                        sweep: Millideg(md),
                    });
                    at = to;
                }
            }
        }
    }
    out
}

/// The least distance between segments `p0 p1` and `q0 q1`, and how far along each the
/// nearest points are (as fractions).
fn nearest(p0: F, p1: F, q0: F, q1: F) -> (f64, f64, f64) {
    let (u, v) = (sub(p1, p0), sub(q1, q0));
    let den = cross(u, v);
    if den.abs() > 1e-12 {
        let w = sub(q0, p0);
        let (s, t) = (cross(w, v) / den, cross(w, u) / den);
        if (0.0..=1.0).contains(&s) && (0.0..=1.0).contains(&t) {
            return (0.0, s, t);
        }
    }
    let onto = |p: F, a: F, b: F| {
        let ab = sub(b, a);
        let l2 = dot(ab, ab);
        let t = if l2 == 0.0 {
            0.0
        } else {
            (dot(sub(p, a), ab) / l2).clamp(0.0, 1.0)
        };
        (len(sub(p, add(a, scale(ab, t)))), t)
    };
    let mut best = (f64::INFINITY, 0.0, 0.0);
    for (d, s, t) in [
        {
            let (d, t) = onto(p0, q0, q1);
            (d, 0.0, t)
        },
        {
            let (d, t) = onto(p1, q0, q1);
            (d, 1.0, t)
        },
        {
            let (d, s) = onto(q0, p0, p1);
            (d, s, 0.0)
        },
        {
            let (d, s) = onto(q1, p0, p1);
            (d, s, 1.0)
        },
    ] {
        if d < best.0 {
            best = (d, s, t);
        }
    }
    best
}

/// Whether the centreline `segs` (in order of travel) keeps every two of its points at
/// least `pitch` apart, less a nanometre or two of rounding, unless they are close along
/// it too: within twice `pitch`, which a corner of up to 90° needs.
pub(crate) fn keeps_apart(segs: &[Seg], pitch: f64) -> bool {
    // Chords no longer than a tenth of the pitch, each with where it starts along the line.
    let mut chords: Vec<(F, F, f64)> = Vec::new();
    let mut s = 0.0;
    for seg in segs {
        let points = seg.points((pitch / 10.0).max(1_000.0));
        for w in points.windows(2) {
            let l = len(sub(w[1], w[0]));
            chords.push((w[0], w[1], s));
            s += l;
        }
    }
    let lens: Vec<f64> = chords.iter().map(|(a, b, _)| len(sub(*b, *a))).collect();
    let limit = pitch - 2.0;
    for i in 0..chords.len() {
        let (a0, a1, sa) = chords[i];
        for j in i + 2..chords.len() {
            let (b0, b1, sb) = chords[j];
            // Cheap reject on bounding boxes.
            let gap = |lo: f64, hi: f64, lo2: f64, hi2: f64| (lo2 - hi).max(lo - hi2);
            if gap(
                a0[0].min(a1[0]),
                a0[0].max(a1[0]),
                b0[0].min(b1[0]),
                b0[0].max(b1[0]),
            ) > limit
                || gap(
                    a0[1].min(a1[1]),
                    a0[1].max(a1[1]),
                    b0[1].min(b1[1]),
                    b0[1].max(b1[1]),
                ) > limit
            {
                continue;
            }
            let (d, ta, tb) = nearest(a0, a1, b0, b1);
            if d >= limit {
                continue;
            }
            let along = (sb + tb * lens[j]) - (sa + ta * lens[i]);
            if along > 2.0 * pitch + 2.0 {
                return false;
            }
        }
    }
    true
}
