//! A coupled stretch of a Differential Pair as one body:
//! where two lines of a pair's
//! Nets run coupled, the geometry of the stretch as one centreline the pitch wide, and the
//! two Tracks laid again from a centreline that moved.
//!
//! - **A stretch** is a run of segment pairs, one of each line, parallel at one pitch with
//!   an edge-to-edge gap in the pair's coupling window, whose corners are mitred across
//!   the pair (each corner pair on the bisector of its turn), as the pair Tool lays them.
//!   Its two ends are square across: where one line's segment starts or ends further on,
//!   that segment is split there (a corner that does not turn), so the rest of it is an
//!   uncoupled stretch of its own.
//! - **The body** is the stretch's centreline, the midpoints of its corner pairs, two
//!   Tracks and the gap wide. Laid again ([`relay`]), its two Tracks are the centreline's
//!   rails at the stretch's pitch ([`rails::rails`]), each ending exactly where its line
//!   joins the rest: a body whose ends turned, or whose inner Track would fold, has no
//!   Tracks.
//!
//! Lines are corner lists, as the router and [`Pushed`](super::Pushed) hold them: the first
//! line runs `a`, the second runs `b`, in either direction.

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, Uuid};

use super::pair::rails::{self, Side};
use super::pair::{PairSizing, least_gap, sized_in};
use crate::diff_pair::coupling::gap_areas;

pub(super) mod smooth;
pub(super) mod tidy;

/// Two segments are parallel when the sine of the angle between them is at most this, as
/// DRC's coupling test has it.
const PARALLEL: f64 = 1e-3;

/// How far, in nm, the two Tracks' corners may lie off where a body lays them, or two
/// ends off square, and still count: the whole-nanometre rounding of both.
const NEAR: f64 = 3.0;

/// How far, in nm, a Track's corner may lie off where a body laid from the two Tracks'
/// midpoints puts it, and the stretch still be that body: the pair Tool rounds the second
/// Track's corners up to two nanometres off their crossing ([`rails::rails`]), the midpoint
/// rounds to the nanometre, and the body laid again rounds the same way.
const LAID: f64 = 5.0;

/// How far, in nm, a stretch's measured pitch may lie from the pitch its pair's rule gives
/// and still be taken for it: two whole-nanometre corners across the pitch, each up to half a
/// nanometre off both ways (√2 in all), and the measure's own rounding to the nanometre.
const ROUNDED: i64 = 2;

/// A coupled stretch of two lines.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Stretch {
    /// The stretch's first and last corner on the first line, by index, first < last.
    pub a: [usize; 2],
    /// The second line's corners square across from them, by index: the first above the
    /// last where the second line runs the other way.
    pub b: [usize; 2],
    /// The centreline, one point per corner pair.
    pub centre: Vec<Point>,
    /// Centre to centre.
    pub pitch: Nm,
    /// Its gap is the least its pair's rules allow where it runs ([`at_rule`]).
    pub least: bool,
    /// The furthest apart, centre to centre, two Tracks still run coupled: the coupling
    /// window's widest gap and one Track.
    pub reach: f64,
    /// The side of the centreline the first line runs on.
    pub side: Side,
}

impl Stretch {
    /// Its pitch as the two Tracks are laid at it.
    pub fn spacing(&self) -> rails::Pitch {
        rails::Pitch {
            across: self.pitch,
            least: self.least,
        }
    }

    /// The second line's corners in the stretch, in the first line's direction.
    pub fn b_indices(&self) -> Vec<usize> {
        if self.b[0] <= self.b[1] {
            (self.b[0]..=self.b[1]).collect()
        } else {
            (self.b[1]..=self.b[0]).rev().collect()
        }
    }

    /// The body's width: the pitch and one Track, and on each side as far again as the
    /// outer Track's mitred corner at a 45° turn reaches past the body's rounded one (half
    /// the pitch times 1 / cos 22.5° less one), so that the copper of both Tracks lies
    /// inside it wherever the push turns it.
    pub fn width(&self, width: Nm) -> Nm {
        let half = self.pitch.0 as f64 / 2.0;
        let corner = half * (1.0 / (std::f64::consts::PI / 8.0).cos() - 1.0);
        self.pitch + width + Nm(2 * (corner.ceil() as i64 + 1))
    }
}

/// `found`, stretches of two lines of `net`'s pair on `layer`, `width` wide, each at the
/// pitch the pair's rule gives where it runs (`width` and the rule's gap there) wherever its
/// measured pitch is within the whole-nanometre rounding of it ([`ROUNDED`]). A pair laid
/// at 45° measures up to a nanometre or so off the pitch it was laid at (0.886 nm at
/// 0.35 mm): laid again at that measure, rounded, at another angle, the rounding of its new
/// corners would come on top, and the gap be more than a nanometre off the rule's. A
/// stretch at a pitch of its own, further off, keeps it. And whether its gap is the least
/// the rules allow there ([`Stretch::least`]).
pub(crate) fn at_rule(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Uuid,
    width: Nm,
    found: &mut [Stretch],
) {
    let Some(pair) = net.and_then(|net| pcb.diff_pair_of_net(net)) else {
        return;
    };
    let areas = gap_areas(pcb);
    for s in found {
        let (p, q) = (s.centre[0], s.centre[1]);
        let middle = Point::new(Nm((p.x.0 + q.x.0) / 2), Nm((p.y.0 + q.y.0) / 2));
        let on = areas.at(middle);
        let (_, gap) = sized_in(pcb, pair, layer, &on, &PairSizing::default());
        let ruled = width + gap;
        if (s.pitch.0 - ruled.0).abs() <= ROUNDED {
            s.pitch = ruled;
        }
        let floor = least_gap(pcb, pair.uuid, layer, &on);
        s.least = rails::Pitch::of(width, s.pitch - width, floor).least;
    }
}

fn xy(p: Point) -> (f64, f64) {
    (p.x.0 as f64, p.y.0 as f64)
}

fn unit(a: Point, b: Point) -> Option<(f64, f64)> {
    let (dx, dy) = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
    let len = dx.hypot(dy);
    (len > 0.0).then(|| (dx / len, dy / len))
}

/// Segment `k` of `a` and segment `l` of `b` beside it: whether `b` runs the same way, the
/// centre-to-centre distance, and where `b`'s ends lie along `a`'s, from its start.
#[derive(Clone, Copy, Debug)]
struct Beside {
    l: usize,
    forward: bool,
    pitch: f64,
    /// Along `a`'s segment, where `b`'s segment starts and ends in `a`'s direction.
    along: (f64, f64),
}

/// What two lines run coupled by: a Track's width, and the edge-to-edge gaps, in nm, that
/// count where the two face each other at a point.
type Fit<'a> = (f64, &'a dyn Fn(Point) -> (f64, f64));

/// Segment `l` of `b` beside segment `k` of `a`: parallel, with an edge-to-edge gap in
/// `window` at the middle of what they share. With `overlap`, it must also run beside it for more than [`near`].
fn beside(
    a: &[Point],
    k: usize,
    b: &[Point],
    l: usize,
    (width, window): Fit<'_>,
    overlap: bool,
) -> Option<Beside> {
    let d = unit(a[k], a[k + 1])?;
    let e = unit(b[l], b[l + 1])?;
    if (d.0 * e.1 - d.1 * e.0).abs() > PARALLEL {
        return None;
    }
    let forward = d.0 * e.0 + d.1 * e.1 > 0.0;
    let o = xy(a[k]);
    let along = |p: Point| (xy(p).0 - o.0) * d.0 + (xy(p).1 - o.1) * d.1;
    let across = |p: Point| ((xy(p).0 - o.0) * -d.1 + (xy(p).1 - o.1) * d.0).abs();
    let pitch = (across(b[l]) + across(b[l + 1])) / 2.0;
    if pitch < width {
        return None;
    }
    let (s, t) = if forward {
        (along(b[l]), along(b[l + 1]))
    } else {
        (along(b[l + 1]), along(b[l]))
    };
    let len = a_len(a, k);
    let shared = (s.clamp(0.0, len) + t.clamp(0.0, len)) / 2.0;
    let (least, most) = window(along_by(a[k], a[k + 1], shared));
    if !(least..=most).contains(&(pitch - width)) {
        return None;
    }
    let found = Beside {
        l,
        forward,
        pitch,
        along: (s, t),
    };
    (!overlap || self::overlap(a, k, &found) > near(a, k, &found)).then_some(found)
}

/// How far segment `k` of `a` and `m` beside it may overlap and still only meet at their
/// ends: [`NEAR`], and what their directions are out by, over the pitch between them. A
/// piece's whole-nanometre ends fix its direction to a nanometre in its length, so what is
/// square across from one a few pitches long or less is out by nanometres.
fn near(a: &[Point], k: usize, m: &Beside) -> f64 {
    let shorter = a_len(a, k).min(m.along.1 - m.along.0).max(1.0);
    NEAR + m.pitch / shorter
}

/// How far `m` runs beside segment `k` of `a`; 0 or less where it does not.
fn overlap(a: &[Point], k: usize, m: &Beside) -> f64 {
    m.along.1.min(a_len(a, k)) - m.along.0.max(0.0)
}

/// For each segment of `a`, the segment of `b` beside it over the longest stretch.
fn matches(a: &[Point], b: &[Point], fit: Fit<'_>) -> Vec<Option<Beside>> {
    (0..a.len().saturating_sub(1))
        .map(|k| {
            (0..b.len().saturating_sub(1))
                .filter_map(|l| beside(a, k, b, l, fit, true))
                .max_by(|x, y| overlap(a, k, x).total_cmp(&overlap(a, k, y)))
        })
        .collect()
}

/// A run of segment pairs: `a`'s segments `k0..=k1`, `b`'s from `first`.
#[derive(Clone, Copy, Debug)]
struct Run {
    k0: usize,
    k1: usize,
    first: Beside,
    last: Beside,
}

impl Run {
    /// How far along `a` it goes.
    fn length(&self, a: &[Point]) -> f64 {
        (self.k0..=self.k1).map(|k| a_len(a, k)).sum::<f64>()
            - self.first.along.0.max(0.0)
            - (a_len(a, self.k1) - self.last.along.1).max(0.0)
    }

    /// Whether point `p` of segment `k`, of `a` (`true`) or of `b`, lies in it, short of its
    /// ends.
    fn holds(&self, a: &[Point], (of_a, k, p): (bool, usize, Point)) -> bool {
        let (from, to) = if of_a {
            (self.k0, self.k1)
        } else {
            (self.first.l, self.last.l)
        };
        if !(from.min(to)..=from.max(to)).contains(&k) {
            return false;
        }
        // Along `a`'s segment `k`, square across from which `p` lies.
        let along = |k: usize| {
            let d = unit(a[k], a[k + 1]).expect("a matched segment");
            (xy(p).0 - xy(a[k]).0) * d.0 + (xy(p).1 - xy(a[k]).1) * d.1
        };
        (k != from || along(self.k0) > self.first.along.0.max(0.0) + NEAR)
            && (k != to || along(self.k1) < self.last.along.1.min(a_len(a, self.k1)) - NEAR)
    }
}

/// Whether the corner pair `p` (of `a`) and `q` (of `b`) lies on the bisector of the turn
/// from `d1` to `d2`: mitred across the pair.
fn mitred(p: Point, q: Point, d1: (f64, f64), d2: (f64, f64)) -> bool {
    let s = (d1.0 + d2.0, d1.1 + d2.1);
    let len = s.0.hypot(s.1);
    if len < 1e-9 {
        return false;
    }
    let v = (xy(p).0 - xy(q).0, xy(p).1 - xy(q).1);
    ((v.0 * s.0 + v.1 * s.1) / len).abs() <= NEAR
}

/// The segment pair after (`ahead`) or before `m`, segment `k` of `a`'s, where the run goes
/// on through their corners: the next segments of both lines, parallel at the same pitch,
/// their corners mitred across the pair. A short piece between two corners need not run
/// beside its partner at all: the two lie a mitre's reach apart along the run.
fn next(
    a: &[Point],
    b: &[Point],
    k: usize,
    m: Beside,
    ahead: bool,
    fit: Fit<'_>,
) -> Option<Beside> {
    let nb = b.len() - 1;
    let (k2, l2) = match (ahead, m.forward) {
        (true, true) => (k + 1, m.l + 1),
        (true, false) => (k + 1, m.l.checked_sub(1)?),
        (false, true) => (k.checked_sub(1)?, m.l.checked_sub(1)?),
        (false, false) => (k.checked_sub(1)?, m.l + 1),
    };
    if k2 + 1 >= a.len() || l2 >= nb {
        return None;
    }
    let found = beside(a, k2, b, l2, fit, false)?;
    // The corner the two segment pairs share, on each line.
    let (ka, kb) = if ahead { (k, m) } else { (k2, found) };
    let corner_a = a[ka + 1];
    let corner_b = if kb.forward { b[kb.l + 1] } else { b[kb.l] };
    let d1 = unit(a[ka], a[ka + 1])?;
    let d2 = unit(a[ka + 1], a[ka + 2])?;
    (found.forward == m.forward
        && (found.pitch - m.pitch).abs() <= NEAR
        && mitred(corner_a, corner_b, d1, d2))
    .then_some(found)
}

fn runs(a: &[Point], b: &[Point], found: &[Option<Beside>], fit: Fit<'_>) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    let mut k = 0;
    while k < found.len() {
        let Some(seed) = found[k] else {
            k += 1;
            continue;
        };
        let floor = out.last().map_or(0, |r| r.k1 + 1);
        let (mut k0, mut first) = (k, seed);
        while k0 > floor {
            match next(a, b, k0, first, false, fit) {
                Some(m) => {
                    first = m;
                    k0 -= 1;
                }
                None => break,
            }
        }
        let (mut k1, mut last) = (k, seed);
        while let Some(m) = next(a, b, k1, last, true, fit) {
            last = m;
            k1 += 1;
        }
        // A short piece at either end that does not run beside its partner is no part of
        // it: there is nowhere on it to square the end.
        while k0 < k && overlap(a, k0, &first) <= near(a, k0, &first) {
            first = next(a, b, k0, first, true, fit).expect("it came from there");
            k0 += 1;
        }
        while k1 > k && overlap(a, k1, &last) <= near(a, k1, &last) {
            last = next(a, b, k1, last, false, fit).expect("it came from there");
            k1 -= 1;
        }
        out.push(Run {
            k0,
            k1,
            first,
            last,
        });
        k = k1 + 1;
    }
    out
}

fn a_len(a: &[Point], k: usize) -> f64 {
    let (p, q) = (xy(a[k]), xy(a[k + 1]));
    (q.0 - p.0).hypot(q.1 - p.1)
}

/// The point `t` nm along from `from` toward `to`, to the nanometre.
fn along_by(from: Point, to: Point, t: f64) -> Point {
    let d = unit(from, to).expect("a segment with length");
    Point::new(
        Nm((xy(from).0 + d.0 * t).round() as i64),
        Nm((xy(from).1 + d.1 * t).round() as i64),
    )
}

/// The splits that square a run's ends: `(true, segment, point)` for one in `a`,
/// `(false, ..)` for one in `b`.
fn splits(a: &[Point], b: &[Point], run: &Run) -> Vec<(bool, usize, Point)> {
    let mut out = Vec::new();
    // The start: `b`'s segment starts `s` along `a`'s.
    let s = run.first.along.0;
    if s > NEAR {
        out.push((true, run.k0, along_by(a[run.k0], a[run.k0 + 1], s)));
    } else if s < -NEAR {
        // `b`'s segment starts before `a`'s: split it level with `a`'s start.
        let (from, to) = seg(b, run.first);
        let d = unit(a[run.k0], a[run.k0 + 1]).expect("a matched segment");
        out.push((false, run.first.l, level(from, to, a[run.k0], d)));
    }
    let len = a_len(a, run.k1);
    let t = run.last.along.1;
    if t < len - NEAR {
        out.push((true, run.k1, along_by(a[run.k1], a[run.k1 + 1], t)));
    } else if t > len + NEAR {
        let (from, to) = seg(b, run.last);
        let d = unit(a[run.k1], a[run.k1 + 1]).expect("a matched segment");
        out.push((false, run.last.l, level(from, to, a[run.k1 + 1], d)));
    }
    out
}

/// `b`'s segment of `m`, in `a`'s direction.
fn seg(b: &[Point], m: Beside) -> (Point, Point) {
    if m.forward {
        (b[m.l], b[m.l + 1])
    } else {
        (b[m.l + 1], b[m.l])
    }
}

/// The point of segment `from`–`to` square across from `at` on a parallel segment running
/// in direction `d`.
fn level(from: Point, to: Point, at: Point, d: (f64, f64)) -> Point {
    let t = (xy(at).0 - xy(from).0) * d.0 + (xy(at).1 - xy(from).1) * d.1;
    let e = unit(from, to).expect("a segment with length");
    let dot = d.0 * e.0 + d.1 * e.1;
    along_by(from, to, t / dot)
}

/// Splits `points`' segment `k` at `at` for each `(k, at)`: the last segment first, and in
/// one segment the split further along first, so each goes in at `k + 1`.
fn split(points: &mut Vec<Point>, mut at: Vec<(usize, Point)>) {
    let from = |k: usize, p: Point, points: &[Point]| dist(points[k], p);
    at.sort_by(|x, y| {
        y.0.cmp(&x.0)
            .then(from(y.0, y.1, points).total_cmp(&from(x.0, x.1, points)))
    });
    at.dedup();
    for (k, p) in at {
        if p != points[k] && p != points[k + 1] {
            points.insert(k + 1, p);
        }
    }
}

fn dist(p: Point, q: Point) -> f64 {
    (xy(q).0 - xy(p).0).hypot(xy(q).1 - xy(p).1)
}

/// The coupled stretches of lines `a` and `b` (Tracks `width` wide, coupled at an
/// edge-to-edge gap in `window`, nm, where they face each other), with each line split where a stretch ends part way
/// along one of its segments.
pub(crate) fn find(
    a: &mut Vec<Point>,
    b: &mut Vec<Point>,
    width: Nm,
    window: &dyn Fn(Point) -> (f64, f64),
) -> Vec<Stretch> {
    let fit = (width.0 as f64, window);
    let (in_a, in_b) = (levels(a, b, fit), levels(b, a, fit));
    split(a, in_a);
    split(b, in_b);
    let found = matches(a, b, fit);
    let mut in_a = Vec::new();
    let mut in_b = Vec::new();
    let runs_found = runs(a, b, &found, fit);
    for run in &runs_found {
        for (first, k, p) in splits(a, b, run) {
            // Past a corner one Track may run beside the other's piece before it: such a
            // short run takes nothing from the longer one that goes on through there.
            let within =
                |other: &Run| other.length(a) > run.length(a) && other.holds(a, (first, k, p));
            if runs_found.iter().any(within) {
                continue;
            }
            if first {
                in_a.push((k, p));
            } else {
                in_b.push((k, p));
            }
        }
    }
    split(a, in_a);
    split(b, in_b);
    let found = matches(a, b, fit);
    runs(a, b, &found, fit)
        .into_iter()
        .filter_map(|run| stretch(a, b, &run, fit))
        .collect()
}

/// The splits of `a` level with where `b`, straight on beside it, is broken in two: at a Rule
/// Area's edge the pair crosses at a slant, say, each Track breaks at a place of its own. So
/// a run goes on past a break in one line only, as past one in both.
fn levels(a: &[Point], b: &[Point], fit: Fit<'_>) -> Vec<(usize, Point)> {
    let mut out = Vec::new();
    for l in 1..b.len().saturating_sub(1) {
        let (Some(d), Some(e)) = (unit(b[l - 1], b[l]), unit(b[l], b[l + 1])) else {
            continue;
        };
        let turn = (d.0 * e.1 - d.1 * e.0).abs();
        if turn > PARALLEL || d.0 * e.0 + d.1 * e.1 <= 0.0 {
            continue;
        }
        for k in 0..a.len().saturating_sub(1) {
            let on = |l: usize| {
                beside(a, k, b, l, fit, true).map(|m| {
                    if m.forward {
                        m.along
                    } else {
                        (m.along.1, m.along.0)
                    }
                })
            };
            // Level with the break, from the piece before it, else the one after.
            let Some(t) = on(l - 1).map(|m| m.1).or_else(|| on(l).map(|m| m.0)) else {
                continue;
            };
            if t > NEAR && t < a_len(a, k) - NEAR {
                out.push((k, along_by(a[k], a[k + 1], t)));
            }
        }
    }
    out
}

/// Which segments of `a` a segment of `b` runs beside, coupled: parallel, with a gap in
/// `window`, along more than a few nanometres.
pub(crate) fn beside_any(
    a: &[Point],
    b: &[Point],
    width: Nm,
    window: &dyn Fn(Point) -> (f64, f64),
) -> Vec<bool> {
    matches(a, b, (width.0 as f64, window))
        .iter()
        .map(Option::is_some)
        .collect()
}

/// The stretch a run with square ends is, if its two lines are what a body lays.
fn stretch(a: &[Point], b: &[Point], run: &Run, (width, window): Fit<'_>) -> Option<Stretch> {
    if run.first.along.0.abs() > NEAR || (run.last.along.1 - a_len(a, run.k1)).abs() > NEAR {
        return None;
    }
    let (b0, b1) = if run.first.forward {
        (run.first.l, run.last.l + 1)
    } else {
        (run.first.l + 1, run.last.l)
    };
    let mut s = Stretch {
        a: [run.k0, run.k1 + 1],
        b: [b0, b1],
        centre: Vec::new(),
        pitch: Nm(run.first.pitch.round() as i64),
        least: false,
        reach: 0.0,
        side: Side::Left,
    };
    let bs = s.b_indices();
    let ks: Vec<usize> = (s.a[0]..=s.a[1]).collect();
    if bs.len() != ks.len() {
        return None;
    }
    s.centre = ks
        .iter()
        .zip(&bs)
        .map(|(&k, &l)| rails::midpoint([a[k], b[l]]))
        .collect();
    s.reach = window(rails::midpoint([s.centre[0], s.centre[1]])).1 + width;
    // Which side the first line runs on: the side whose rail lies on it.
    let [left, _] = rails::rails(&s.centre, (1, 0), Side::Left, s.spacing());
    s.side = if dist(left[0], a[s.a[0]]) <= dist(left[0], b[s.b[0]]) {
        Side::Left
    } else {
        Side::Right
    };
    // The body must lay the two lines as they are.
    let [ra, rb] = laid(&s, &s.centre)?;
    let same = |rail: &[Point], at: &[usize], line: &[Point]| {
        rail.iter().zip(at).all(|(p, &i)| dist(*p, line[i]) <= LAID)
    };
    (same(&ra, &ks, a) && same(&rb, &bs, b)).then_some(s)
}

/// The two Tracks of `centre` at the stretch's pitch, the first line's then the second's,
/// both in the first line's direction; `None` where a Track folds back.
fn laid(s: &Stretch, centre: &[Point]) -> Option<[Vec<Point>; 2]> {
    if centre.len() < 2 {
        return None;
    }
    let [ra, rb] = rails::rails(centre, (1, 0), s.side, s.spacing());
    for rail in [&ra, &rb] {
        for (r, c) in rail.windows(2).zip(centre.windows(2)) {
            let (Some(d), Some(e)) = (unit(r[0], r[1]), unit(c[0], c[1])) else {
                return None;
            };
            if d.0 * e.0 + d.1 * e.1 <= 0.0 {
                return None;
            }
        }
    }
    Some([ra, rb])
}

/// Whether every two segments of rails `ra` and `rb` that run coupled, parallel and
/// overlapping along no further than `reach` apart, lie `pitch` apart (within the
/// whole-nanometre rounding): a jog of the centreline smaller than its mitres can leave
/// one rail's run beyond it beside the other's before it, coupled and off the gap.
fn holds_pitch(ra: &[Point], rb: &[Point], pitch: Nm, reach: f64) -> bool {
    off_pitch(ra, rb, pitch, reach) == 0
}

/// How many two segments of rails `ra` and `rb` run coupled off the `pitch`
/// ([`holds_pitch`]).
pub(super) fn off_pitch(ra: &[Point], rb: &[Point], pitch: Nm, reach: f64) -> usize {
    let pitch = pitch.0 as f64;
    let mut off = 0;
    for p in ra.windows(2) {
        let Some(d) = unit(p[0], p[1]) else {
            continue;
        };
        let (o, len) = (xy(p[0]), dist(p[0], p[1]));
        for q in rb.windows(2) {
            let Some(e) = unit(q[0], q[1]) else {
                continue;
            };
            if (d.0 * e.1 - d.1 * e.0).abs() > PARALLEL {
                continue;
            }
            let rel = |r: Point| (xy(r).0 - o.0, xy(r).1 - o.1);
            let along = |r: Point| rel(r).0 * d.0 + rel(r).1 * d.1;
            let across = |r: Point| (rel(r).1 * d.0 - rel(r).0 * d.1).abs();
            let (s0, s1) = (along(q[0]).min(along(q[1])), along(q[0]).max(along(q[1])));
            let overlap = s1.min(len) - s0.max(0.0);
            let apart = (across(q[0]) + across(q[1])) / 2.0;
            if !(overlap <= NEAR || (apart - pitch).abs() <= NEAR || apart > reach) {
                off += 1;
            }
        }
    }
    off
}

/// The stretch `s` of lines `a` and `b` laid again along `centre` (with the same ends):
/// its corners on the first line, then on the second, each in its own line's direction,
/// ending exactly where the line joins the rest. `None` where the body can't be laid: its
/// ends turned, so a Track would leave its joint, a Track folds back, or the two run
/// beside each other off the pitch (a jog smaller than its mitres).
pub(crate) fn relay(
    s: &Stretch,
    centre: &[Point],
    a: &[Point],
    b: &[Point],
) -> Option<[Vec<Point>; 2]> {
    let [mut ra, mut rb] = laid(s, centre)?;
    if !holds_pitch(&ra, &rb, s.pitch, s.reach) {
        return None;
    }
    let bs = s.b_indices();
    let ends = [
        (&mut ra, a[s.a[0]], a[s.a[1]]),
        (&mut rb, b[bs[0]], b[bs[bs.len() - 1]]),
    ];
    for (rail, first, last) in ends {
        let n = rail.len();
        if dist(rail[0], first) > NEAR || dist(rail[n - 1], last) > NEAR {
            return None;
        }
        rail[0] = first;
        rail[n - 1] = last;
    }
    if s.b[0] > s.b[1] {
        rb.reverse();
    }
    Some([ra, rb])
}
