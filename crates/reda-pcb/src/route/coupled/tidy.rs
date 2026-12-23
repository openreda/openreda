//! A pushed body's centreline made layable:
//! the shove walks a body round
//! what pushes it as it walks a Track, and can leave shapes one Track takes but a pair
//! can't. Its two Tracks are mitred at each corner, so where the centreline steps aside
//! by less than the mitres' lean, one Track's run beyond the step lies beside the other's
//! before it, off the gap; a short notch or hook folds a Track; and a body whose end
//! turned leaves its joints.
//!
//! Tidying changes the centreline a step at a time until both Tracks lay, each step the
//! change that leaves the fewest faults in the two Tracks (a fold, a micro-segment, two
//! runs coupled off the gap, an end off its joint), then the smallest: a short run between
//! two segments folds into the corner where they meet; a short segment lengthens, a
//! segment next to it moving away along it; a step between two parallel runs closes, or
//! opens to the least the mitres allow; and an end that turned leaves its joint square
//! again before it turns. Every new segment must be clear, so the body only moves where it
//! has room.

use std::f64::consts::SQRT_2;

use reda_model::geom::{Nm, Point};

use super::{NEAR, Stretch, dist, off_pitch, rails, relay, unit, xy};

/// How many changes tidying makes before it gives up.
const TRIES: usize = 24;

/// How far, in nm, a new segment may lie off the direction it keeps: the rounding of its
/// new corners.
const STRAY: f64 = 2.0;

type Vector = (f64, f64);

fn delta(p: Point, q: Point) -> Vector {
    (xy(q).0 - xy(p).0, xy(q).1 - xy(p).1)
}

fn cross(u: Vector, v: Vector) -> f64 {
    u.0 * v.1 - u.1 * v.0
}

fn dot(u: Vector, v: Vector) -> f64 {
    u.0 * v.0 + u.1 * v.1
}

fn norm(u: Vector) -> f64 {
    u.0.hypot(u.1)
}

fn at(p: Point, v: Vector) -> Point {
    Point::new(
        Nm((xy(p).0 + v.0).round() as i64),
        Nm((xy(p).1 + v.1).round() as i64),
    )
}

/// Whether `v` runs the way `d` does: forward, and off its line by no more than
/// [`STRAY`] over its length.
fn along(v: Vector, d: Vector) -> bool {
    norm(v) > NEAR && dot(v, d) > 0.0 && cross(v, d).abs() / norm(d) <= STRAY
}

/// Where the line through `p` along `d` meets the one through `q` along `e`, to the
/// nanometre; `None` where they are parallel.
fn meet(p: Point, d: Vector, q: Point, e: Vector) -> Option<Point> {
    let den = cross(d, e);
    if den.abs() <= 1e-3 * norm(d) * norm(e) {
        return None;
    }
    let t = cross(delta(p, q), e) / den;
    Some(at(p, (d.0 * t, d.1 * t)))
}

/// How far the corners of `new` lie from the line `old`, at most.
fn change(old: &[Point], new: &[Point]) -> f64 {
    new.iter()
        .map(|&q| {
            old.windows(2)
                .map(|w| {
                    let (d, v) = (delta(w[0], w[1]), delta(w[0], q));
                    let t = (dot(v, d) / dot(d, d).max(1.0)).clamp(0.0, 1.0);
                    norm((v.0 - d.0 * t, v.1 - d.1 * t))
                })
                .fold(f64::INFINITY, f64::min)
        })
        .fold(0.0, f64::max)
}

/// The segments of `new` that `old` does not have.
fn fresh<'a>(old: &'a [Point], new: &'a [Point]) -> impl Iterator<Item = (Point, Point)> + 'a {
    new.windows(2)
        .map(|w| (w[0], w[1]))
        .filter(|&(p, q)| !old.windows(2).any(|w| (w[0], w[1]) == (p, q)))
}

/// The two Tracks of stretch `s` (of lines `a` and `b`) laid along `raw`, a centreline the
/// shove left, or along the nearest centreline to it that a pair can take, each of its new
/// segments `clear`, and no Track's segment `micro` nm long or shorter; `None` where there
/// is none.
pub(crate) fn tidy(
    s: &Stretch,
    raw: &[Point],
    a: &[Point],
    b: &[Point],
    micro: f64,
    clear: &dyn Fn(Point, Point) -> bool,
) -> Option<[Vec<Point>; 2]> {
    let layable = |c: &[Point]| {
        relay(s, c, a, b).filter(|tracks| {
            tracks
                .iter()
                .all(|t| t.windows(2).all(|w| dist(w[0], w[1]) > micro))
        })
    };
    if let Some(tracks) = layable(raw) {
        return Some(tracks);
    }
    let n = s.centre.len();
    let shape = Shape {
        // The least step aside between two parallel runs: twice the mitres' lean at a 45°
        // corner, half the pitch times tan 22.5°.
        step: s.pitch.0 as f64 * (SQRT_2 - 1.0) + 2.0 * NEAR,
        ends: [
            delta(s.centre[0], s.centre[1]),
            delta(s.centre[n - 2], s.centre[n - 1]),
        ],
    };
    let faults = |c: &[Point]| faults(s, c, a, b, micro);
    let mut c = raw.to_vec();
    let mut seen = vec![c.clone()];
    for _ in 0..TRIES {
        let now = faults(&c);
        let mut found = shape.changes(&c);
        found.retain(|new| !seen.contains(new));
        let mut found: Vec<(usize, f64, Vec<Point>)> = found
            .into_iter()
            .map(|new| (faults(&new), change(&c, &new), new))
            .filter(|(f, ..)| *f <= now)
            .collect();
        found.sort_by(|x, y| {
            (x.0, x.1, x.2.len())
                .partial_cmp(&(y.0, y.1, y.2.len()))
                .expect("finite lengths")
        });
        let (.., next) = found
            .into_iter()
            .find(|(.., new)| fresh(&c, new).all(|(p, q)| clear(p, q)))?;
        if let Some(tracks) = layable(&next) {
            return Some(tracks);
        }
        seen.push(next.clone());
        c = next;
    }
    None
}

/// How many faults the two Tracks of stretch `s` laid along centreline `c` have: a segment
/// that folds back or is `micro` nm long or shorter, two runs coupled off the pitch, an end
/// off its joint.
fn faults(s: &Stretch, c: &[Point], a: &[Point], b: &[Point], micro: f64) -> usize {
    if c.len() < 2 {
        return usize::MAX;
    }
    let [ra, rb] = rails::rails(c, (1, 0), s.side, s.spacing());
    let mut n = off_pitch(&ra, &rb, s.pitch, s.reach);
    for rail in [&ra, &rb] {
        for (r, w) in rail.windows(2).zip(c.windows(2)) {
            let folds = match (unit(r[0], r[1]), unit(w[0], w[1])) {
                (Some(d), Some(e)) => dot(d, e) <= 0.0,
                _ => true,
            };
            n += usize::from(folds || dist(r[0], r[1]) <= micro);
        }
    }
    let bs = s.b_indices();
    let joints = [
        (ra[0], a[s.a[0]]),
        (ra[ra.len() - 1], a[s.a[1]]),
        (rb[0], b[bs[0]]),
        (rb[rb.len() - 1], b[bs[bs.len() - 1]]),
    ];
    n + joints.iter().filter(|(p, q)| dist(*p, *q) > NEAR).count()
}

/// What a tidy centreline keeps.
struct Shape {
    /// The least step aside between two parallel runs, nm.
    step: f64,
    /// The directions the centreline leaves its two ends in: where the Tracks join.
    ends: [Vector; 2],
}

impl Shape {
    /// Each change tidying may make to centreline `c`, every new corner keeping the
    /// directions of the segments it joins.
    fn changes(&self, c: &[Point]) -> Vec<Vec<Point>> {
        let m = c.len() - 1;
        let d = |j: usize| delta(c[j], c[j + 1]);
        let mut out = Vec::new();
        // A run of up to three segments, one of them short, folded into the corner where
        // the segments either side meet.
        for i in 0..m {
            for r in 1..=3 {
                let q = i + r + 1;
                if q >= m || (i + 1..q).all(|j| norm(d(j)) >= 3.0 * self.step) {
                    continue;
                }
                let Some(x) = meet(c[i], d(i), c[q], d(q)) else {
                    continue;
                };
                if along(delta(c[i], x), d(i)) && along(delta(x, c[q + 1]), d(q)) {
                    out.push([&c[..=i], &[x], &c[q + 1..]].concat());
                }
            }
        }
        // A segment shorter than the least step, lengthened: the segment before it moving
        // back along it, or the one after it on.
        for j in 1..m.saturating_sub(1) {
            let len = norm(d(j));
            if len >= self.step {
                continue;
            }
            let more = 2.0 * self.step - len;
            let by = (d(j).0 / len * more, d(j).1 / len * more);
            if j >= 2 {
                let p = at(c[j], (-by.0, -by.1));
                if let Some(x) = meet(c[j - 2], d(j - 2), p, d(j - 1))
                    && along(delta(c[j - 2], x), d(j - 2))
                    && along(delta(x, p), d(j - 1))
                    && along(delta(p, c[j + 1]), d(j))
                {
                    out.push([&c[..=j - 2], &[x, p], &c[j + 1..]].concat());
                }
            }
            if j + 2 < m {
                let q = at(c[j + 1], by);
                if let Some(y) = meet(q, d(j + 1), c[j + 2], d(j + 2))
                    && along(delta(c[j], q), d(j))
                    && along(delta(q, y), d(j + 1))
                    && along(delta(y, c[j + 3]), d(j + 2))
                {
                    out.push([&c[..=j], &[q, y], &c[j + 3..]].concat());
                }
            }
        }
        // A step aside between two parallel runs, by connector `j`, smaller than the
        // least: closed, either run moving onto the other's line, or opened to the least,
        // either run moving away from the other.
        for j in 1..m.saturating_sub(1) {
            let (p, q) = (d(j - 1), d(j + 1));
            let unit = (p.0 / norm(p), p.1 / norm(p));
            if !along(q, p) || cross(unit, q).abs() > STRAY {
                continue;
            }
            let aside = cross(unit, d(j));
            if aside.abs() <= NEAR || aside.abs() >= self.step {
                continue;
            }
            let more = self.step - aside.abs() + 1.0;
            let away = (
                -unit.1 * aside.signum() * more,
                unit.0 * aside.signum() * more,
            );
            let r = (j + 2 < m).then(|| d(j + 2));
            let o = (j >= 2).then(|| d(j - 2));
            if let Some(r) = r {
                // Q onto P's line.
                if let Some(x) = meet(c[j], p, c[j + 2], r)
                    && along(delta(c[j - 1], x), p)
                    && along(delta(x, c[j + 3]), r)
                {
                    out.push([&c[..j], &[x], &c[j + 3..]].concat());
                }
                // Q further from P.
                let q0 = at(c[j + 1], away);
                if let (Some(y), Some(z)) = (meet(c[j], d(j), q0, q), meet(q0, q, c[j + 2], r))
                    && along(delta(c[j], y), d(j))
                    && along(delta(y, z), q)
                    && along(delta(z, c[j + 3]), r)
                {
                    out.push([&c[..=j], &[y, z], &c[j + 3..]].concat());
                }
            }
            if let Some(o) = o {
                // P onto Q's line.
                if let Some(x) = meet(c[j - 2], o, c[j + 1], q)
                    && along(delta(c[j - 2], x), o)
                    && along(delta(x, c[j + 2]), q)
                {
                    out.push([&c[..=j - 2], &[x], &c[j + 2..]].concat());
                }
                // P further from Q.
                let p0 = at(c[j], (-away.0, -away.1));
                if let (Some(x), Some(y)) = (meet(c[j - 2], o, p0, p), meet(p0, p, c[j + 1], d(j)))
                    && along(delta(c[j - 2], x), o)
                    && along(delta(x, y), p)
                    && along(delta(y, c[j + 1]), d(j))
                {
                    out.push([&c[..=j - 2], &[x, y], &c[j + 1..]].concat());
                }
            }
        }
        // An end that turned: square to its joint again for a stub, then turning.
        if m >= 2 {
            let [first, last] = self.ends;
            for stub in [self.step, 2.0 * self.step] {
                if !along(d(0), first) {
                    let u = stub / norm(first);
                    let s = at(c[0], (first.0 * u, first.1 * u));
                    if let Some(x) = meet(s, d(0), c[1], d(1))
                        && along(delta(s, x), d(0))
                        && along(delta(x, c[2]), d(1))
                    {
                        out.push([&[c[0], s, x], &c[2..]].concat());
                    }
                }
                if !along(d(m - 1), last) {
                    let u = stub / norm(last);
                    let s = at(c[m], (-last.0 * u, -last.1 * u));
                    if let Some(x) = meet(c[m - 2], d(m - 2), s, d(m - 1))
                        && along(delta(c[m - 2], x), d(m - 2))
                        && along(delta(x, s), d(m - 1))
                    {
                        out.push([&c[..=m - 2], &[x, s, c[m]]].concat());
                    }
                }
            }
        }
        out
    }
}
