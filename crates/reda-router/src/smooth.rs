//! Smoothing: the last pass of a routing move, which shortens copper and removes needless
//! corners.
//!
//! It works on one straight line at a time, given as its corners, on bare geometry: the
//! caller says whether a segment keeps the rules (`clear`), so the same pass smooths the
//! route and each pushed neighbour. The line's two ends never move, and neither does any
//! point up to [`Smoothing::from`] or at one of the [`Smoothing::fixed`] places.
//!
//! - **Every value cleans up**: repeated points, corners that do not turn, pieces that
//!   double back, and micro-segments (no longer than [`Smoothing::micro`]). A micro-segment
//!   goes with the run round it: replaced by the corner where the segments either side meet
//!   (which keeps their directions), or by a link between two of its points, or, where it
//!   steps out to a run beside the line and back, by that run moved out until neither step
//!   is one, whichever changes the line least and keeps the rules.
//! - **[`Smoothing::shorten`]** also replaces runs of segments by a shorter link: one
//!   straight segment where the directions allow, else two segments, or the corner where
//!   the run's first and last segments meet. A run is replaced only where the result is
//!   shorter, or as long with fewer corners. From each point the run is doubled in length
//!   until a replacement fails, then halved back, so a long sawtooth goes in a few tests.
//! - **New segments keep the line's directions** ([`Angles`]): smoothing keeps the corner
//!   style it finds.
//! - **A centred entry into a Pad** ([`Entry`]) moves off the Pad's axes only for a saving
//!   larger than its penalty, and an entry already off them is never pulled back.
//!
//! Shortening spends the budget, one step per segment tested and whatever the caller's
//! `clear` charges for its test (the copper it measures), and stops where it runs out. The
//! clean-up spends nothing and always runs: it is bounded by the number of micro-segments,
//! and a line left with them fails DRC.

use reda_geom::{Millideg, Nm, Point};

use crate::budget::{Budget, OutOfSteps};

/// How far, in nanometres, a segment may stray from a direction and still run in it, and
/// a point from a line and still lie on it: a crossing on a 45° hull edge can fall on a
/// half nanometre.
const STRAY: i64 = 2;

/// Lengths closer than this, in nanometres, count as equal, so rounding a new corner to
/// the nanometre never makes a replacement look shorter.
const EQUAL: f64 = 2.0;

/// How much rounding a segment's two ends to the nanometre may change its length, in
/// nanometres: √2 at most, taken up to 2.
const ROUNDING: f64 = 2.0;

/// The directions a smoothed segment may run in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Angles {
    /// Horizontal and vertical.
    Orthogonal,
    /// Horizontal, vertical and 45°.
    Octagonal,
    /// Any angle.
    Any,
}

impl Angles {
    /// The narrowest set of directions every segment of `points` runs in.
    pub fn of(points: &[Point]) -> Angles {
        [Angles::Orthogonal, Angles::Octagonal]
            .into_iter()
            .find(|angles| points.windows(2).all(|w| angles.allows(w[0], w[1])))
            .unwrap_or(Angles::Any)
    }

    /// Whether a segment from `a` to `b` runs in one of these directions, within
    /// [`STRAY`].
    pub fn allows(self, a: Point, b: Point) -> bool {
        let (dx, dy) = ((b.x.0 - a.x.0).abs(), (b.y.0 - a.y.0).abs());
        match self {
            Angles::Orthogonal => dx <= STRAY || dy <= STRAY,
            Angles::Octagonal => dx <= STRAY || dy <= STRAY || (dx - dy).abs() <= STRAY,
            Angles::Any => true,
        }
    }

    /// The ways from `a` to `b` in these directions, each as its corners between them: one
    /// straight segment where it runs in them, else two segments in each posture (straight
    /// then diagonal before diagonal then straight; horizontal then vertical before
    /// vertical then horizontal).
    pub(crate) fn links(self, a: Point, b: Point) -> Vec<Vec<Point>> {
        if self.allows(a, b) {
            return vec![Vec::new()];
        }
        let (dx, dy) = (b.x.0 - a.x.0, b.y.0 - a.y.0);
        match self {
            Angles::Any => vec![Vec::new()],
            Angles::Orthogonal => vec![vec![Point::new(b.x, a.y)], vec![Point::new(a.x, b.y)]],
            Angles::Octagonal => {
                let m = dx.abs().min(dy.abs());
                let (sx, sy) = (dx.signum() * m, dy.signum() * m);
                vec![
                    vec![Point::new(Nm(b.x.0 - sx), Nm(b.y.0 - sy))],
                    vec![Point::new(Nm(a.x.0 + sx), Nm(a.y.0 + sy))],
                ]
            }
        }
    }
}

/// A line end on a Pad, whose entry smoothing is less willing to move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The Pad's rotation. The entry is centred while the segment from the end runs along
    /// one of the Pad's axes.
    pub rotation: Millideg,
    /// The length a change must save to take a centred entry off the Pad's axes.
    pub penalty: Nm,
}

impl Entry {
    /// Whether the segment from `end` towards `to` runs along one of the Pad's axes.
    fn along(self, end: Point, to: Point) -> bool {
        let r = (self.rotation.0 as f64 / 1000.0).to_radians();
        let (dx, dy) = ((to.x.0 - end.x.0) as f64, (to.y.0 - end.y.0) as f64);
        let (u, v) = (dx * r.cos() + dy * r.sin(), dy * r.cos() - dx * r.sin());
        u.abs() <= STRAY as f64 || v.abs() <= STRAY as f64
    }
}

/// What one smoothing pass may do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Smoothing {
    /// Shorten runs and remove needless corners (`weak` and `strong`); off, only clean up.
    pub shorten: bool,
    /// The points up to this index stay where they are (copper placed earlier).
    pub from: usize,
    /// Places where a point stays where it is: a pushed line's corners that the push did
    /// not move, which are board copper this route did not push.
    pub fixed: Vec<Point>,
    /// The directions new segments may run in.
    pub angles: Angles,
    /// The micro-segment length: no segment the pass makes is this short or shorter, and
    /// those it finds go where it can. Zero for none.
    pub micro: Nm,
    /// The line's start and end, where each sits on a Pad.
    pub entries: [Option<Entry>; 2],
}

/// `points` smoothed: the same ends, every new segment kept `clear`. Shortening spends
/// `budget`, one step per segment it tests, and stops where it runs out.
///
/// `clear(a, b, budget)` says whether the segment from `a` to `b` keeps the rules, and
/// takes what its test costs from `budget`; a test it cannot pay for is not clear. Where
/// smoothing spends nothing (the clean-up), it hands `clear` a budget of its own that never
/// runs out.
pub fn smooth(
    points: &[Point],
    s: &Smoothing,
    clear: &impl Fn(Point, Point, &mut Budget) -> bool,
    budget: &mut Budget,
) -> Vec<Point> {
    let mut pts = points.to_vec();
    let pass = Pass { s, clear };
    pass.tidy_exact(&mut pts);
    if pts.len() < 3 {
        return pts;
    }
    let n = pts.len();
    let guarded = [
        s.entries[0].filter(|e| e.along(pts[0], pts[1])),
        s.entries[1].filter(|e| e.along(pts[n - 1], pts[n - 2])),
    ];
    let off_centre = [
        s.entries[0].filter(|e| !e.along(pts[0], pts[1])),
        s.entries[1].filter(|e| !e.along(pts[n - 1], pts[n - 2])),
    ];
    let pass = Guarded {
        pass,
        guarded,
        off_centre,
    };
    if s.shorten {
        pass.shorten(&mut pts, budget);
    }
    pass.micro(&mut pts);
    pass.pass.tidy_near(&mut pts);
    pts
}

struct Pass<'a, C> {
    s: &'a Smoothing,
    clear: &'a C,
}

impl<C: Fn(Point, Point, &mut Budget) -> bool> Pass<'_, C> {
    /// Whether the point at `k` may move or go.
    fn movable(&self, pts: &[Point], k: usize) -> bool {
        k > self.s.from && k + 1 < pts.len() && !self.s.fixed.contains(&pts[k])
    }

    /// Whether every point strictly between `i` and `j` may move or go.
    fn free_between(&self, pts: &[Point], i: usize, j: usize) -> bool {
        (i + 1..j).all(|k| self.movable(pts, k))
    }

    /// Drops repeated points, corners that do not turn and points where the line doubles
    /// straight back: none of these changes the copper, so none needs a test.
    fn tidy_exact(&self, pts: &mut Vec<Point>) {
        let mut k = self.s.from + 1;
        while k + 1 < pts.len() {
            if !self.movable(pts, k) {
                k += 1;
                continue;
            }
            let (a, b, c) = (pts[k - 1], pts[k], pts[k + 1]);
            if b == a || b == c || cross(a, b, c) == 0 {
                pts.remove(k);
                k = (k - 1).max(self.s.from + 1);
            } else {
                k += 1;
            }
        }
    }

    /// Drops points within [`STRAY`] of the line through their neighbours, where the
    /// straightened segment runs in the line's directions and keeps the rules.
    fn tidy_near(&self, pts: &mut Vec<Point>) {
        let mut k = self.s.from + 1;
        while k + 1 < pts.len() {
            if !self.movable(pts, k) {
                k += 1;
                continue;
            }
            let (a, b, c) = (pts[k - 1], pts[k], pts[k + 1]);
            let off = cross(a, b, c).unsigned_abs() as f64 / dist(a, c).max(1.0);
            if off <= STRAY as f64
                && a != c
                && self.s.angles.allows(a, c)
                && !self.micro_segment(a, c)
                && (self.clear)(a, c, &mut Budget::new(u64::MAX))
            {
                pts.remove(k);
                k = (k - 1).max(self.s.from + 1);
            } else {
                k += 1;
            }
        }
    }

    fn micro_segment(&self, a: Point, b: Point) -> bool {
        self.s.micro.0 > 0 && dist(a, b) <= self.s.micro.0 as f64
    }

    /// The corners between `i` and `i + 3` of a step out and back, the run from `i + 1`
    /// to `i + 2` beside the line through `i` and `i + 3` (within [`STRAY`]), with a step
    /// out to it and back, where a step is a micro-segment: that run moved further out,
    /// each step lengthened along its own line, until neither step is a micro-segment. A
    /// walk round a hull that reaches only a few µm into the line steps out by that much
    /// and no further, and no other repair keeps clear of the hull. The run keeps its
    /// direction and the steps theirs; it only moves away from what it went round.
    fn deepened(&self, pts: &[Point], i: usize) -> Option<Vec<Point>> {
        let micro = self.s.micro.0 as f64;
        let [a, b, c, d] = [pts[i], pts[i + 1], pts[i + 2], pts[i + 3]];
        if micro <= 0.0 || !(self.micro_segment(a, b) || self.micro_segment(c, d)) {
            return None;
        }
        let run = dist(b, c);
        if run == 0.0 {
            return None;
        }
        // The unit normal to the run, on the side the steps go out to.
        let (ux, uy) = ((c.x.0 - b.x.0) as f64 / run, (c.y.0 - b.y.0) as f64 / run);
        let mut n = (-uy, ux);
        let depth = |from: Point, to: Point, n: (f64, f64)| {
            (to.x.0 - from.x.0) as f64 * n.0 + (to.y.0 - from.y.0) as f64 * n.1
        };
        if depth(a, b, n) < 0.0 {
            n = (uy, -ux);
        }
        // A step out and back off one line: `a` and `d` on a line beside the run, each
        // step more than the rounding of a point off it.
        let (h1, h2) = (depth(a, b, n), depth(d, c, n));
        if h1.min(h2) <= STRAY as f64 || (h1 - h2).abs() > STRAY as f64 {
            return None;
        }
        // Each step's length grows with its depth; the run moves out by the most either
        // step needs to be longer than a micro-segment once its ends are rounded.
        let want = micro + ROUNDING;
        let out = [(a, b, h1), (d, c, h2)]
            .iter()
            .map(|&(p, q, h)| h * (want / dist(p, q) - 1.0))
            .fold(0.0, f64::max);
        if out <= 0.0 {
            return None;
        }
        let along = |from: Point, to: Point, h: f64| {
            let k = (h + out) / h;
            Point::new(
                Nm(from.x.0 + ((to.x.0 - from.x.0) as f64 * k).round() as i64),
                Nm(from.y.0 + ((to.y.0 - from.y.0) as f64 * k).round() as i64),
            )
        };
        let (b2, c2) = (along(a, b, h1), along(d, c, h2));
        // Steps that lean in towards each other may meet before they are long enough.
        let still = (c2.x.0 - b2.x.0) as f64 * ux + (c2.y.0 - b2.y.0) as f64 * uy;
        (still > micro).then(|| vec![b2, c2])
    }
}

/// The pass with each end's entry guarded when it is centred, and kept off the Pad's
/// axes when it is not.
struct Guarded<'a, C> {
    pass: Pass<'a, C>,
    guarded: [Option<Entry>; 2],
    off_centre: [Option<Entry>; 2],
}

/// A replacement for the run between two points: its corners between them, and what it
/// costs.
struct Candidate {
    interior: Vec<Point>,
    cost: f64,
    corners: usize,
    /// Whether it brings an end's off-centre entry onto the Pad's axes.
    centres: bool,
}

impl<C: Fn(Point, Point, &mut Budget) -> bool> Guarded<'_, C> {
    /// The ways to replace the run from `i` to `j`: the links between its ends, then the
    /// corner where its first and last segments meet.
    fn shapes(&self, pts: &[Point], i: usize, j: usize) -> Vec<Vec<Point>> {
        let mut out = self.pass.s.angles.links(pts[i], pts[j]);
        if j >= i + 3
            && let Some(x) = meet(pts[i], pts[i + 1], pts[j - 1], pts[j])
        {
            out.push(vec![x]);
        }
        out
    }

    /// The run from `i` to `j` with `interior` between, if every segment of it has length,
    /// runs in the line's directions and is no micro-segment, with what it costs.
    fn candidate(
        &self,
        pts: &[Point],
        i: usize,
        j: usize,
        interior: Vec<Point>,
    ) -> Option<Candidate> {
        let run = with(pts[i], &interior, pts[j]);
        let m = run.len() - 1;
        let centres = (i == 0 && self.off_centre[0].is_some_and(|e| e.along(run[0], run[1])))
            || (j + 1 == pts.len()
                && self.off_centre[1].is_some_and(|e| e.along(run[m], run[m - 1])));
        let ok = run.windows(2).all(|w| {
            w[0] != w[1]
                && self.pass.s.angles.allows(w[0], w[1])
                && !self.pass.micro_segment(w[0], w[1])
        });
        ok.then(|| Candidate {
            cost: self.cost(pts, i, j, &run),
            corners: corners(pts, i, j, &run),
            centres,
            interior,
        })
    }

    /// The run's length, with each guarded entry's penalty where the run takes it off the
    /// Pad's axes.
    fn cost(&self, pts: &[Point], i: usize, j: usize, run: &[Point]) -> f64 {
        let mut cost = length(run);
        if i == 0
            && let Some(e) = self.guarded[0]
            && !e.along(run[0], run[1])
        {
            cost += e.penalty.0 as f64;
        }
        let m = run.len() - 1;
        if j + 1 == pts.len()
            && let Some(e) = self.guarded[1]
            && !e.along(run[m], run[m - 1])
        {
            cost += e.penalty.0 as f64;
        }
        cost
    }

    /// Whether every new segment of the run keeps the rules, a step of `budget` each.
    fn clear(
        &self,
        from: Point,
        interior: &[Point],
        to: Point,
        budget: &mut Budget,
    ) -> Result<bool, OutOfSteps> {
        for w in with(from, interior, to).windows(2) {
            budget.spend(1)?;
            if !(self.pass.clear)(w[0], w[1], budget) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The best replacement for the run from `i` to `j` that is shorter, or as long with
    /// fewer corners, and keeps the rules.
    fn better(
        &self,
        pts: &[Point],
        i: usize,
        j: usize,
        budget: &mut Budget,
    ) -> Result<Option<Vec<Point>>, OutOfSteps> {
        let old = &pts[i..=j];
        let (cost, turns) = (self.cost(pts, i, j, old), corners(pts, i, j, old));
        let mut found: Vec<Candidate> = self
            .shapes(pts, i, j)
            .into_iter()
            .filter_map(|interior| self.candidate(pts, i, j, interior))
            // A run as long with fewer corners never brings an off-centre entry back to the
            // centre: only a shorter one may, as it would move the entry anyway.
            .filter(|c| {
                c.cost < cost - EQUAL || (!c.centres && c.cost <= cost + EQUAL && c.corners < turns)
            })
            .collect();
        found.sort_by(|a, b| {
            (a.cost, a.corners, a.interior.len())
                .partial_cmp(&(b.cost, b.corners, b.interior.len()))
                .expect("finite lengths")
        });
        for c in found {
            if self.clear(pts[i], &c.interior, pts[j], budget)? {
                return Ok(Some(c.interior));
            }
        }
        Ok(None)
    }

    /// Replaces runs by shorter links, from each point in turn, the longest run that takes
    /// one, until the budget runs out.
    fn shorten(&self, pts: &mut Vec<Point>, budget: &mut Budget) {
        let mut i = self.pass.s.from;
        // Each replacement shortens the line or takes a corner out, so the pass ends; the
        // cap only guards against a cycle of near-equal lengths.
        let mut replacements = 4 * pts.len() + 16;
        while i + 2 < pts.len() && replacements > 0 {
            // A run ends at the first point after `i` that stays, the line's end at the
            // latest.
            let n = (i + 1..pts.len())
                .find(|&k| !self.pass.movable(pts, k))
                .map_or(pts.len(), |k| k + 1);
            if i + 2 >= n {
                i += 1;
                continue;
            }
            let mut good: Option<(usize, Vec<Point>)> = None;
            let mut bad = None;
            let mut span = 2;
            loop {
                let j = (i + span).min(n - 1);
                match self.better(pts, i, j, budget) {
                    Err(OutOfSteps) => return,
                    Ok(Some(interior)) => good = Some((j, interior)),
                    Ok(None) => {
                        bad = Some(j);
                        break;
                    }
                }
                if j == n - 1 {
                    break;
                }
                span *= 2;
            }
            if let Some(mut hi) = bad {
                let mut lo = good.as_ref().map_or(i + 1, |g| g.0);
                while hi - lo > 1 {
                    let mid = (lo + hi) / 2;
                    match self.better(pts, i, mid, budget) {
                        Err(OutOfSteps) => return,
                        Ok(Some(interior)) => {
                            good = Some((mid, interior));
                            lo = mid;
                        }
                        Ok(None) => hi = mid,
                    }
                }
            }
            match good {
                Some((j, interior)) => {
                    pts.splice(i + 1..j, interior);
                    replacements -= 1;
                }
                None => i += 1,
            }
        }
    }

    /// Takes out every micro-segment a point of which may move, each with the run round
    /// it, where some replacement keeps the rules.
    fn micro(&self, pts: &mut Vec<Point>) {
        if self.pass.s.micro.0 <= 0 {
            return;
        }
        let mut s = self.pass.s.from;
        while s + 1 < pts.len() {
            if !self.pass.micro_segment(pts[s], pts[s + 1]) {
                s += 1;
                continue;
            }
            match self.repair(pts, s) {
                Some((i, j, interior)) => {
                    pts.splice(i + 1..j, interior);
                    s = i.max(self.pass.s.from);
                }
                None => s += 1,
            }
        }
    }

    /// The replacement that takes out the micro-segment from `s` to `s + 1` and changes
    /// the line least: the run from `i` to `j` round it, two points either way at most,
    /// whose corners stray least from the old run's (then which changes the length least).
    fn repair(&self, pts: &[Point], s: usize) -> Option<(usize, usize, Vec<Point>)> {
        let n = pts.len();
        let from = self.pass.s.from;
        let mut found: Vec<(f64, f64, usize, usize, usize, Vec<Point>)> = Vec::new();
        for i in s.saturating_sub(2).max(from)..=s {
            for j in (s + 1).max(i + 2)..=(s + 3).min(n - 1) {
                if !self.pass.free_between(pts, i, j) {
                    continue;
                }
                let old = &pts[i..=j];
                let cost = self.cost(pts, i, j, old);
                let deeper = (j == i + 3).then(|| self.pass.deepened(pts, i)).flatten();
                for interior in self.shapes(pts, i, j).into_iter().chain(deeper) {
                    if let Some(c) = self.candidate(pts, i, j, interior) {
                        let new = with(pts[i], &c.interior, pts[j]);
                        let stray = apart(old, &new).max(apart(&new, old));
                        found.push((
                            stray,
                            (c.cost - cost).abs(),
                            c.interior.len(),
                            i,
                            j,
                            c.interior,
                        ));
                    }
                }
            }
        }
        found.sort_by(|a, b| {
            (a.0, a.1, a.2, a.4 - a.3)
                .partial_cmp(&(b.0, b.1, b.2, b.4 - b.3))
                .expect("finite lengths")
        });
        let mut free = Budget::new(u64::MAX);
        found
            .into_iter()
            .find(|(.., i, j, interior)| {
                self.clear(pts[*i], interior, pts[*j], &mut free) == Ok(true)
            })
            .map(|(.., i, j, interior)| (i, j, interior))
    }
}

/// How far the corners of `a` lie from the line through `b`, at most.
fn apart(a: &[Point], b: &[Point]) -> f64 {
    a.iter()
        .map(|&q| {
            b.windows(2)
                .map(|w| to_segment(q, w[0], w[1]))
                .fold(f64::INFINITY, f64::min)
        })
        .fold(0.0, f64::max)
}

/// The distance from `q` to the segment from `a` to `b`.
fn to_segment(q: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
    let (qx, qy) = ((q.x.0 - a.x.0) as f64, (q.y.0 - a.y.0) as f64);
    let l2 = dx * dx + dy * dy;
    let t = if l2 == 0.0 {
        0.0
    } else {
        ((qx * dx + qy * dy) / l2).clamp(0.0, 1.0)
    };
    (qx - t * dx).hypot(qy - t * dy)
}

/// `from`, then `interior`, then `to`.
fn with(from: Point, interior: &[Point], to: Point) -> Vec<Point> {
    let mut run = Vec::with_capacity(interior.len() + 2);
    run.push(from);
    run.extend_from_slice(interior);
    run.push(to);
    run
}

/// The corners of `run`, standing for the points from `i` to `j` of `pts`: its inner
/// points where the line turns, and its ends where they turn against the points either
/// side.
fn corners(pts: &[Point], i: usize, j: usize, run: &[Point]) -> usize {
    let mut line = Vec::with_capacity(run.len() + 2);
    if i > 0 {
        line.push(pts[i - 1]);
    }
    line.extend_from_slice(run);
    if j + 1 < pts.len() {
        line.push(pts[j + 1]);
    }
    line.windows(3).filter(|w| turns(w[0], w[1], w[2])).count()
}

/// Whether the line turns at `b`: `b` is off the line from `a` to `c` by more than
/// [`STRAY`], or the line doubles back there.
fn turns(a: Point, b: Point, c: Point) -> bool {
    let off = cross(a, b, c).unsigned_abs() as f64 / dist(a, c).max(1.0);
    let ahead = (b.x.0 - a.x.0) as i128 * (c.x.0 - b.x.0) as i128
        + (b.y.0 - a.y.0) as i128 * (c.y.0 - b.y.0) as i128;
    off > STRAY as f64 || ahead < 0
}

/// Where the line through `a` and `b` meets the line through `c` and `d`, rounded to the
/// nanometre, when that is ahead of `a` and short of `d`.
fn meet(a: Point, b: Point, c: Point, d: Point) -> Option<Point> {
    let r = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
    let q = ((d.x.0 - c.x.0) as f64, (d.y.0 - c.y.0) as f64);
    let denom = r.0 * q.1 - r.1 * q.0;
    if denom.abs() < 1e-9 * (r.0.hypot(r.1) * q.0.hypot(q.1)).max(1.0) {
        return None;
    }
    let ca = ((c.x.0 - a.x.0) as f64, (c.y.0 - a.y.0) as f64);
    let t = (ca.0 * q.1 - ca.1 * q.0) / denom;
    let u = (ca.0 * r.1 - ca.1 * r.0) / denom;
    if t <= 0.0 || u >= 1.0 {
        return None;
    }
    let x = (a.x.0 as f64 + t * r.0).round();
    let y = (a.y.0 as f64 + t * r.1).round();
    Some(Point::new(Nm(x as i64), Nm(y as i64)))
}

/// The cross product of `b - a` and `c - b`: zero where `a`, `b`, `c` lie on one line.
fn cross(a: Point, b: Point, c: Point) -> i128 {
    let (ux, uy) = ((b.x.0 - a.x.0) as i128, (b.y.0 - a.y.0) as i128);
    let (vx, vy) = ((c.x.0 - b.x.0) as i128, (c.y.0 - b.y.0) as i128);
    ux * vy - uy * vx
}

fn dist(a: Point, b: Point) -> f64 {
    ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64)
}

/// The length along `points`.
pub fn length(points: &[Point]) -> f64 {
    points.windows(2).map(|w| dist(w[0], w[1])).sum()
}
