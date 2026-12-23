//! The pair's two Tracks from its centreline, and the Lead-ins that join them to the
//! starts.
//!
//! - Each Track runs on a line parallel to a centreline segment, half the pitch (width
//!   plus gap) to one side. A corner is where two such lines cross, so a sharp corner
//!   mitres both Tracks and the gap stays exact through it: the outer Track is longer.
//! - The second Track rounds to the whole nanometre against the first, at the pitch or up to
//!   a nanometre over, never under: a pair's gap is often its `gap.min`, or the clearance,
//!   and DRC flags copper any nearer. A run ends level: each Track's end is square across
//!   the centreline's end.
//! - In `45_arc` and `90_arc` a rounded corner of the centreline is an arc on each Track,
//!   all three concentric ([`fillets`]): the inner Track's radius is the centreline's less
//!   half the pitch, the outer's more, so the gap is exact through the bend.

use std::collections::BTreeMap;

use reda_model::TrackGeometry;
use reda_model::geom::{Millideg, Nm, Point, arc_centre};

use super::super::CornerMode;
use super::super::arcs::Fillet;
use crate::copper::shape::{BoardShape as _, Shape};

/// Which side of the centreline a Track runs, looking along the route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub fn other(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

/// How far apart, centre to centre, a pair's two Tracks are laid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pitch {
    pub across: Nm,
    /// The gap there is the least a rule allows, which no rounding may take from: the
    /// second Track's points are at least [`Self::across`] from the first's. Else they are
    /// the nearest to it, up to a nanometre either way: at an angle other than 0°, 45° or
    /// 90° no whole-nanometre corner may be at least that far from both the first Track's
    /// pieces and less than 1.4 nm over.
    pub least: bool,
}

impl Pitch {
    /// The pitch of Tracks `width` wide and `gap` apart, where the rules allow no gap under
    /// `floor`. A gap a nanometre over that counts as it, as the rounding takes as much.
    pub fn of(width: Nm, gap: Nm, floor: Nm) -> Pitch {
        Pitch {
            across: width + gap,
            least: gap.0 <= floor.0 + 1,
        }
    }
}

impl From<Nm> for Pitch {
    fn from(across: Nm) -> Pitch {
        Pitch {
            across,
            least: false,
        }
    }
}

/// A Lead-in bend closer than this to either end of its Lead-in is dropped, so no
/// micro-segment is laid.
const SHORT: f64 = 1_000.0;

/// A line `a·x + b·y = c`. One at 0°, 45° or 90° has whole-number `a`, `b` and `c`.
#[derive(Clone, Copy, Debug)]
struct Line {
    a: f64,
    b: f64,
    c: f64,
}

pub(in crate::route) fn octilinear(d: (i64, i64)) -> bool {
    d.0 == 0 || d.1 == 0 || d.0.abs() == d.1.abs()
}

fn delta(from: Point, to: Point) -> (i64, i64) {
    (to.x.0 - from.x.0, to.y.0 - from.y.0)
}

impl Line {
    /// The line through `at` across direction `d`.
    fn across(at: Point, d: (i64, i64)) -> Line {
        let (a, b) = if octilinear(d) {
            (d.0.signum() as f64, d.1.signum() as f64)
        } else {
            let len = (d.0 as f64).hypot(d.1 as f64);
            (d.0 as f64 / len, d.1 as f64 / len)
        };
        Line {
            a,
            b,
            c: a * at.x.0 as f64 + b * at.y.0 as f64,
        }
    }

    /// The line through `at` along `d`, moved `offset` nm to its left (to its right where
    /// `offset` is negative). On lines at 0°, 45° and 90° the coefficients stay whole
    /// numbers and only the move is a fraction, so a crossing rounds once, to the nearest
    /// nanometre, halves away from zero: a mirror or a quarter turn of the centreline gives
    /// the same Tracks mirrored or turned.
    fn offset(at: Point, d: (i64, i64), offset: f64) -> Line {
        let (a, b, norm) = if octilinear(d) {
            // The left normal (−dy, dx), kept as signs.
            let (a, b) = ((-d.1).signum() as f64, d.0.signum() as f64);
            (a, b, a.hypot(b))
        } else {
            let len = (d.0 as f64).hypot(d.1 as f64);
            (-d.1 as f64 / len, d.0 as f64 / len, 1.0)
        };
        let c = a * at.x.0 as f64 + b * at.y.0 as f64;
        Line {
            a,
            b,
            c: c + offset * norm,
        }
    }

    fn cross(self, other: Line) -> Option<Point> {
        self.cross_on(other, &[])
    }

    /// Where `self` and `other` cross, unrounded.
    fn crossing(self, other: Line) -> Option<(f64, f64)> {
        let det = self.a * other.b - other.a * self.b;
        if det.abs() < 1e-9 {
            return None;
        }
        Some((
            (self.c * other.b - other.c * self.b) / det,
            (self.a * other.c - other.a * self.c) / det,
        ))
    }

    /// The crossing of `self` and `other` on the whole nanometre, as the other Track's
    /// point beside the first's `beside` pieces (each a point and a direction): of the
    /// points around it, the one whose distance across from each piece is nearest `pitch`,
    /// then nearest the lines `on`, then nearest the crossing. Held `at_least` the pitch, of
    /// the points further and further out until one is held, and those around where the
    /// pieces' lines, moved the pitch towards it, cross.
    fn cross_beside(
        self,
        other: Line,
        on: &[Line],
        beside: &[Beside],
        (pitch, at_least): (f64, bool),
    ) -> Option<Point> {
        let (x, y) = self.crossing(other)?;
        let fine = |v: f64| (v * 1e6).round() as i64;
        type Key = (i64, i64, i64, (i64, i64));
        let mut best: Option<(Key, Point)> = None;
        let search = |best: &mut Option<(Key, Point)>, (cx, cy): (f64, f64), reach: i64| {
            let (rx, ry) = (cx.round() as i64, cy.round() as i64);
            for dx in -reach..=reach {
                for dy in -reach..=reach {
                    let p = Point::new(Nm(rx + dx), Nm(ry + dy));
                    let (px, py) = (p.x.0 as f64, p.y.0 as f64);
                    let across = beside
                        .iter()
                        .map(|&((ax, ay), (ux, uy))| {
                            let d = (ux * (py - ay) - uy * (px - ax)).abs() / ux.hypot(uy);
                            // Held at least at the pitch and a tenth of a nanometre (two pieces a
                            // hair off parallel are a hair nearer measured from the other one), a
                            // point nearer comes after every point as far or further.
                            if at_least && d < pitch + 0.1 {
                                1e3 + pitch + 0.1 - d
                            } else {
                                // A piece's whole-nanometre ends fix its line to a
                                // nanometre in its length. One further from the point than
                                // it is long, as between two sharp corners, says that much
                                // less there of where the other Track goes.
                                let along = (ux * (px - ax) + uy * (py - ay)) / ux.hypot(uy);
                                let beyond = (along - ux.hypot(uy)).max(-along) / ux.hypot(uy);
                                let known = if beyond > 1.0 { beyond } else { 0.0 };
                                ((d - pitch).abs() - known).max(0.0)
                            }
                        })
                        .fold(0.0, f64::max);
                    let off = on.iter().map(|l| l.off(p)).fold(0.0, f64::max);
                    let near = (px - x).hypot(py - y);
                    let key = (fine(across), fine(off), fine(near), outward(p));
                    if best.is_none_or(|(k, _)| key < k) {
                        *best = Some((key, p));
                    }
                }
            }
        };
        let held = |best: &Option<(Key, Point)>| best.is_some_and(|(k, _)| k.0 < fine(1e3));
        // Held at least at the pitch, the nearest whole nanometre at or past it on two
        // pieces at once can be √2 nm out (a lattice square a nanometre wide may hold no
        // point), and further at a sharp corner, where the room past both pieces is a
        // narrow wedge: the search widens until it holds one.
        let reaches: &[i64] = if at_least { &[3, 8, 24] } else { &[2] };
        for &reach in reaches {
            if held(&best) {
                break;
            }
            search(&mut best, (x, y), reach);
        }
        if !at_least {
            return best.map(|(_, p)| p);
        }
        // Held at least, also around where the pieces' lines, moved the pitch towards
        // this Track, cross: the points nearest the pitch past both lie there. The pieces
        // beside may lie a few nanometres off this Track's own lines (a short piece's
        // direction, from its two rounded ends, is a little off, and tilts the corners laid
        // against it), and the first point held at least near the Track's own crossing is
        // then on the wedge's edge, nanometres over; or, at a sharp turn, out of reach.
        let moved: Vec<Line> = beside
            .iter()
            .map(|&((ax, ay), (ux, uy))| {
                let len = ux.hypot(uy);
                let (a, b) = (-uy / len, ux / len);
                let side = (a * (x - ax) + b * (y - ay)).signum();
                Line {
                    a,
                    b,
                    c: a * ax + b * ay + side * pitch,
                }
            })
            .collect();
        let at = match moved[..] {
            [one] => Some((
                x - one.a * (one.a * x + one.b * y - one.c),
                y - one.b * (one.a * x + one.b * y - one.c),
            )),
            [one, two, ..] => one.crossing(two),
            [] => None,
        };
        if let Some(at) = at {
            search(&mut best, at, 3);
            if !held(&best) {
                search(&mut best, at, 8);
            }
        }
        best.map(|(_, p)| p)
    }

    /// The crossing of `self` and `other` on the whole nanometre: of the nine points
    /// around it, the one nearest the lines `on` (the Track's own lines, whose distance
    /// from the other Track's is the gap), then nearest the crossing. Every choice turns
    /// and mirrors with the lines, so a mirror or quarter turn gives the same point.
    fn cross_on(self, other: Line, on: &[Line]) -> Option<Point> {
        let (x, y) = self.crossing(other)?;
        let (rx, ry) = (x.round() as i64, y.round() as i64);
        // In millionths of a nanometre, so that ties a turn makes stay ties.
        let fine = |v: f64| (v * 1e6).round() as i64;
        type Key = (i64, i64, (i64, i64));
        let mut best: Option<(Key, Point)> = None;
        for dx in -1..=1 {
            for dy in -1..=1 {
                let p = Point::new(Nm(rx + dx), Nm(ry + dy));
                let off = on.iter().map(|l| l.off(p)).fold(0.0, f64::max);
                let near = ((rx + dx) as f64 - x).hypot((ry + dy) as f64 - y);
                let key = (fine(off), fine(near), outward(p));
                if best.is_none_or(|(k, _)| key < k) {
                    best = Some((key, p));
                }
            }
        }
        best.map(|(_, p)| p)
    }

    /// How far `p` is from the line, in nm.
    fn off(&self, p: Point) -> f64 {
        (self.a * p.x.0 as f64 + self.b * p.y.0 as f64 - self.c).abs() / self.a.hypot(self.b)
    }
}

/// `points` without a point equal to the one before it.
pub fn dedup(points: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for &p in points {
        if out.last() != Some(&p) {
            out.push(p);
        }
    }
    out
}

/// The Track on `side` of `centre`, one point per centreline point: square across the
/// centreline at both ends, mitred at each corner. `heading` is the run's direction where
/// the centreline is a single point. `first` is the side of the pair's first Net, whose
/// Track rounds to the whole nanometre on its own; the other's rounds against it
/// ([`rails`]).
pub fn rail(
    centre: &[Point],
    heading: (i64, i64),
    side: Side,
    first: Side,
    pitch: impl Into<Pitch>,
) -> Vec<Point> {
    let [a, b] = rails(centre, heading, first, pitch);
    if side == first { a } else { b }
}

/// Both Tracks of `centre` ([`rail`]): on side `first`, then on the other, within a
/// nanometre of `pitch` apart and, where it is the least, never under it ([`lanes`]).
pub fn rails(
    centre: &[Point],
    heading: (i64, i64),
    first: Side,
    pitch: impl Into<Pitch>,
) -> [Vec<Point>; 2] {
    let pitch = pitch.into();
    let half = pitch.across.0 as f64 / 2.0;
    let offsets = match first {
        Side::Left => [half, -half],
        Side::Right => [-half, half],
    };
    let mut lanes = lanes(centre, heading, &offsets, pitch.least).into_iter();
    let one = lanes.next().expect("two lanes");
    let other = lanes.next().expect("two lanes");
    [one, other]
}

/// The Tracks of `centre` at `offsets` (nm to the left of it, a negative one to the
/// right), one point per centreline point each, square across at both ends and mitred at
/// each corner.
///
/// The first Track rounds to the whole nanometre on its own, to the point nearest its own
/// lines. Each next one, on a piece at an angle other than 0°, 45° or 90°, rounds against
/// the one before it, to within a nanometre of the distance across between their offsets:
/// rounded on its own it could be up to 1.4 nm off. Held `at_least` that distance, it does
/// so on every piece, and is never nearer: a clearance between a Bundle's neighbours, or a
/// pair's least gap, is not the rounding's to take from. The rounding never adds up across
/// the Tracks, however many there are.
pub fn lanes(
    centre: &[Point],
    heading: (i64, i64),
    offsets: &[f64],
    at_least: bool,
) -> Vec<Vec<Point>> {
    let n = centre.len();
    let dirs: Vec<(i64, i64)> = centre.windows(2).map(|w| delta(w[0], w[1])).collect();
    let dir = |i: usize| -> (i64, i64) {
        // A zero-length segment takes the direction before it, else after it.
        let mut d = dirs.get(i).copied().unwrap_or(heading);
        let mut j = i;
        while d == (0, 0) && j > 0 {
            j -= 1;
            d = dirs[j];
        }
        if d == (0, 0) {
            d = dirs
                .iter()
                .copied()
                .find(|&d| d != (0, 0))
                .unwrap_or(heading);
        }
        d
    };
    // Point `i` at `offset`: the two lines it is the crossing of, the Track's own lines,
    // and the pieces it ends, by index and direction.
    let corner = |i: usize, offset: f64| -> Corner {
        let square = |at: Point, d: (i64, i64), pieces: Vec<(usize, (i64, i64))>| {
            let along = Line::offset(at, d, offset);
            Corner {
                lines: (along, Line::across(at, d)),
                on: vec![along],
                pieces,
                fallback: at,
            }
        };
        if n == 1 {
            return square(centre[0], heading, vec![]);
        }
        if i == 0 {
            return square(centre[0], dir(0), vec![(0, dir(0))]);
        }
        if i == n - 1 {
            return square(centre[n - 1], dir(n - 2), vec![(n - 2, dir(n - 2))]);
        }
        let (before, after) = (dir(i - 1), dir(i));
        let (into, out_of) = (
            Line::offset(centre[i - 1], before, offset),
            Line::offset(centre[i], after, offset),
        );
        let pieces = vec![(i - 1, before), (i, after)];
        if into.crossing(out_of).is_some() {
            Corner {
                lines: (into, out_of),
                on: vec![into, out_of],
                pieces,
                fallback: centre[i],
            }
        } else {
            let along = Line::offset(centre[i], before, offset);
            Corner {
                lines: (along, Line::across(centre[i], before)),
                on: vec![along],
                pieces,
                fallback: centre[i],
            }
        }
    };
    let alone = |c: &Corner| c.lines.0.cross_on(c.lines.1, &c.on).unwrap_or(c.fallback);
    // Held at least its distance from the lane `before` (at offset `at`) on a centreline
    // of pieces at 0°, 45° and 90° only: each piece's line is the whole number of
    // nanometre steps of its kind (1 nm across a 0° or 90° line, 1/√2 nm across a 45° one)
    // at or past that distance from the one before, so the lane is as near as the whole
    // nanometre allows and never nearer; its corners are where those lines cross, a 90°
    // turn between 45° pieces a step further out where the crossing falls on a half.
    // `None` with a piece at another angle.
    let snapped = |before: &[Point], offset: f64, at: f64| -> Option<Vec<Point>> {
        let sign = if offset >= at { 1.0 } else { -1.0 };
        let step = |d: (i64, i64)| -> Option<Line> {
            if !octilinear(d) || d == (0, 0) {
                return None;
            }
            Some(Line {
                a: (-d.1).signum() as f64,
                b: d.0.signum() as f64,
                c: 0.0,
            })
        };
        let past = |mut line: Line, ends: &[Point]| -> Line {
            let c_of = |p: &Point| line.a * p.x.0 as f64 + line.b * p.y.0 as f64;
            let outer = ends.iter().map(|p| c_of(p) * sign).fold(f64::MIN, f64::max) * sign;
            let gap = ((offset - at).abs() * line.a.hypot(line.b) - 1e-6).ceil();
            line.c = outer + sign * gap;
            line
        };
        // The point of `line` nearest `(x, y)`.
        let on = |line: Line, (x, y): (f64, f64)| -> Point {
            if line.b != 0.0 {
                let x = x.round();
                Point::new(
                    Nm(x as i64),
                    Nm(((line.c - line.a * x) / line.b).round() as i64),
                )
            } else {
                let y = y.round();
                Point::new(Nm((line.c / line.a).round() as i64), Nm(y as i64))
            }
        };
        let square = |line: Line, i: usize, d: (i64, i64)| -> Option<Point> {
            Some(on(line, line.crossing(Line::across(centre[i], d))?))
        };
        if n == 1 {
            let line = past(step(heading)?, &before[..1]);
            return Some(vec![square(line, 0, heading)?]);
        }
        let mut lines: Vec<Line> = Vec::with_capacity(n - 1);
        for j in 0..n - 1 {
            lines.push(past(step(dir(j))?, &before[j..=j + 1]));
        }
        let whole =
            |(x, y): (f64, f64)| (x - x.round()).abs() < 1e-6 && (y - y.round()).abs() < 1e-6;
        for j in 1..n - 1 {
            if let Some(p) = lines[j - 1].crossing(lines[j])
                && !whole(p)
            {
                lines[j].c += sign;
            }
        }
        let mut lane = Vec::with_capacity(n);
        lane.push(square(lines[0], 0, dir(0))?);
        for i in 1..n - 1 {
            lane.push(match lines[i - 1].crossing(lines[i]) {
                Some((x, y)) => Point::new(Nm(x.round() as i64), Nm(y.round() as i64)),
                None => square(lines[i - 1], i, dir(i - 1))?,
            });
        }
        lane.push(square(lines[n - 2], n - 1, dir(n - 2))?);
        Some(lane)
    };
    let mut out: Vec<Vec<Point>> = Vec::with_capacity(offsets.len());
    for (t, &offset) in offsets.iter().enumerate() {
        let lane: Vec<Point> = match t.checked_sub(1).map(|p| (&out[p], offsets[p])) {
            None => (0..n).map(|i| alone(&corner(i, offset))).collect(),
            Some((before, at)) if at_least && snapped(before, offset, at).is_some() => {
                snapped(before, offset, at).expect("checked")
            }
            Some((before, at)) => (0..n)
                .map(|i| {
                    let c = corner(i, offset);
                    let diagonal = |d: (i64, i64)| d.0 != 0 && d.1 != 0;
                    if n == 1 && at_least && diagonal(heading) {
                        // A single point: beside the one before, across the heading.
                        let a = before[0];
                        let beside = [(
                            (a.x.0 as f64, a.y.0 as f64),
                            (heading.0 as f64, heading.1 as f64),
                        )];
                        return c
                            .lines
                            .0
                            .cross_beside(
                                c.lines.1,
                                &c.on,
                                &beside,
                                ((offset - at).abs(), at_least),
                            )
                            .unwrap_or_else(|| alone(&c));
                    }
                    if c.pieces.iter().all(|&(_, d)| octilinear(d)) && !at_least {
                        return alone(&c);
                    }
                    // The Track before's pieces at this point: as laid, or, where one is
                    // a point, along the centreline.
                    let beside: Vec<Beside> = c
                        .pieces
                        .iter()
                        .map(|&(j, d)| {
                            let (a, b) = (before[j], before[j + 1]);
                            let at = (a.x.0 as f64, a.y.0 as f64);
                            if a == b {
                                (at, (d.0 as f64, d.1 as f64))
                            } else {
                                (at, ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64))
                            }
                        })
                        .collect();
                    c.lines
                        .0
                        .cross_beside(c.lines.1, &c.on, &beside, ((offset - at).abs(), at_least))
                        .unwrap_or_else(|| alone(&c))
                })
                .collect(),
        };
        out.push(lane);
    }
    out
}

/// A piece of the first Track, as a point on it and its direction ([`Line::cross_beside`]).
type Beside = ((f64, f64), (f64, f64));

/// A Track's point at one centreline point ([`rails`]).
struct Corner {
    lines: (Line, Line),
    on: Vec<Line>,
    pieces: Vec<(usize, (i64, i64))>,
    fallback: Point,
}

/// One way to lead both starts into the coupled run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeadIns {
    /// The side the first start's Track runs on.
    pub first: Side,
    /// Where the coupled run's centreline starts.
    pub centre: Point,
    /// Each start's Lead-in, from the start to its Track's first point on the run; a
    /// start already on its Track's line has a Lead-in of the one point.
    pub paths: [Vec<Point>; 2],
}

impl LeadIns {
    /// Their uncoupled length, in nm.
    pub fn length(&self) -> f64 {
        self.paths.iter().map(|p| length(p)).sum()
    }
}

pub fn length(points: &[Point]) -> f64 {
    points
        .windows(2)
        .map(|w| ((w[1].x.0 - w[0].x.0) as f64).hypot((w[1].y.0 - w[0].y.0) as f64))
        .sum()
}

/// The point halfway between two, rounded to the nanometre, halves away from zero.
pub fn midpoint(p: [Point; 2]) -> Point {
    let half = |a: i64, b: i64| ((a + b) as f64 / 2.0).round() as i64;
    Point::new(Nm(half(p[0].x.0, p[1].x.0)), Nm(half(p[0].y.0, p[1].y.0)))
}

/// The integer step along an octilinear `d`: (±1, 0), (0, ±1) or (±1, ±1).
pub(in crate::route) fn unit(d: (i64, i64)) -> (i64, i64) {
    (d.0.signum(), d.1.signum())
}

/// How many pitches past the nearest start the run may begin, so Lead-ins can clear
/// copper in the way of the shortest ones (a partner's long or turned Pad).
pub(in crate::route) const FURTHER: i64 = 6;

/// The ways of leading `starts` into a run that leaves in direction `heading`, shortest
/// first: each start on either side (or on `first` only, when given), the run starting
/// where both Lead-ins first reach it or up to [`FURTHER`] pitches on, and each Lead-in
/// shape the Corner mode allows, per start. In `45` and Any Angle a Lead-in meets its
/// Track at 45° at most; in `90` it turns square onto it.
pub fn lead_ins(
    starts: [Point; 2],
    heading: (i64, i64),
    corner: CornerMode,
    pitch: impl Into<Pitch>,
    first: Option<Side>,
) -> Vec<LeadIns> {
    lead_ins_across(starts, heading, corner, pitch, first, 0.0)
}

/// [`lead_ins`] onto a run whose centreline lies `across` (nm, to the left of `heading`)
/// beside the starts' midpoint.
pub fn lead_ins_across(
    starts: [Point; 2],
    heading: (i64, i64),
    corner: CornerMode,
    pitch: impl Into<Pitch>,
    first: Option<Side>,
    across: f64,
) -> Vec<LeadIns> {
    let spacing = pitch.into();
    let pitch = spacing.across;
    // Lead-ins are uncoupled: in `45_arc` and `90_arc` they bend sharp, as in the straight
    // modes; only the coupled run's corners are arcs.
    let corner = corner.straight();
    let (hx, hy) = (heading.0 as f64, heading.1 as f64);
    let len = hx.hypot(hy);
    if len == 0.0 {
        return Vec::new();
    }
    let u = (hx / len, hy / len);
    let v = (-u.1, u.0);
    let mid = midpoint(starts);
    let frame = |p: Point| {
        let (x, y) = ((p.x.0 - mid.x.0) as f64, (p.y.0 - mid.y.0) as f64);
        (x * u.0 + y * u.1, x * v.0 + y * v.1)
    };
    let half = pitch.0 as f64 / 2.0;
    let sides = match first {
        Some(side) => vec![side],
        None => vec![Side::Left, Side::Right],
    };
    let mut out = Vec::new();
    for side in sides {
        let side_of = [side, side.other()];
        // How far along the run must start for each Lead-in to fit.
        let reach = (0..2)
            .map(|i| {
                let (su, sv) = frame(starts[i]);
                let rv = across
                    + if side_of[i] == Side::Left {
                        half
                    } else {
                        -half
                    };
                let off = (rv - sv).abs();
                su + if corner == CornerMode::Deg90 {
                    0.0
                } else {
                    off
                }
            })
            .fold(0.0f64, f64::max);
        for further in 0..=FURTHER {
            let reach = reach + (further * pitch.0) as f64;
            let centre = if octilinear(heading) {
                let step = unit(heading);
                let per = (step.0 as f64).hypot(step.1 as f64);
                let k = (reach / per).ceil() as i64;
                Point::new(Nm(mid.x.0 + step.0 * k), Nm(mid.y.0 + step.1 * k))
            } else {
                Point::new(
                    Nm((mid.x.0 as f64 + u.0 * reach).round() as i64),
                    Nm((mid.y.0 as f64 + u.1 * reach).round() as i64),
                )
            };
            let centre = Point::new(
                Nm(centre.x.0 + (v.0 * across).round() as i64),
                Nm(centre.y.0 + (v.1 * across).round() as i64),
            );
            let ends = side_of.map(|s| rail(&[centre], heading, s, side_of[0], spacing)[0]);
            // Both starts the same shape first, so a tie keeps the matching pair.
            let shapes = shapes(corner);
            let same = shapes.iter().map(|&s| [s, s]);
            let mixed = shapes
                .iter()
                .flat_map(|&a| shapes.iter().map(move |&b| [a, b]))
                .filter(|[a, b]| a != b);
            for shape in same.chain(mixed) {
                let paths = [0, 1].map(|i| lead_in(starts[i], ends[i], heading, corner, shape[i]));
                out.push(LeadIns {
                    first: side,
                    centre,
                    paths,
                });
            }
        }
    }
    // Stable: of equal lengths, the nearer run start and the matching shapes come first.
    out.sort_by(|a, b| a.length().total_cmp(&b.length()));
    out.dedup();
    out
}

/// The Lead-in shapes a Corner mode tries: the turn first, or the straight first.
pub(in crate::route) fn shapes(corner: CornerMode) -> &'static [bool] {
    match corner {
        CornerMode::Any => &[true],
        _ => &[true, false],
    }
}

/// The Lead-in from `start` to `end` on a run heading `heading`: with `turn_first`, a leg
/// across (at 45° in `45`, square in `90`) then one along the run; else the other way
/// round. Any Angle goes straight. A bend too near an end is dropped.
pub(in crate::route) fn lead_in(
    start: Point,
    end: Point,
    heading: (i64, i64),
    corner: CornerMode,
    turn_first: bool,
) -> Vec<Point> {
    let corner = corner.straight();
    if start == end {
        return vec![start];
    }
    if corner == CornerMode::Any || !octilinear(heading) {
        return vec![start, end];
    }
    let along = unit(heading);
    let d = delta(start, end);
    // Which way across the run the Lead-in goes.
    let left = (-along.1, along.0);
    let side = (d.0 * left.0 + d.1 * left.1).signum();
    let across = match corner {
        CornerMode::Deg90 => (left.0 * side, left.1 * side),
        // 45° off the run towards the Track: the run's step plus the across step, taken
        // back to (±1, 0, ±1) components.
        _ => {
            let (x, y) = (along.0 + left.0 * side, along.1 + left.1 * side);
            (x.signum(), y.signum())
        }
    };
    if side == 0 {
        return vec![start, end];
    }
    let (first, second) = if turn_first {
        (across, along)
    } else {
        (along, across)
    };
    // The bend: on the line from `start` along `first` and the line into `end` along
    // `second`.
    let line = |at: Point, d: (i64, i64)| Line::across(at, (-d.1, d.0));
    let Some(bend) = line(start, first).cross(line(end, second)) else {
        return vec![start, end];
    };
    let ahead = |from: Point, to: Point, d: (i64, i64)| {
        let e = delta(from, to);
        e.0 * d.0 + e.1 * d.1 >= 0
    };
    let gone = |p: Point, q: Point| length(&[p, q]) < SHORT;
    if gone(start, bend)
        || gone(bend, end)
        || !ahead(start, bend, first)
        || !ahead(bend, end, second)
    {
        return vec![start, end];
    }
    vec![start, bend, end]
}

/// Both Tracks' arcs, the first Track's (on `sides[0]`, its corners `points[0]`) and the
/// second's, as [`fillets`] lays them, the second beside the first.
///
/// A shallow arc's centre is fixed by its whole-nanometre ends to a few nanometres only, so
/// few ends share one centre. With the first Track's laid on its own, none may be left for
/// the second within a nanometre of the gap, or only ones nanometres off the straight they
/// end, which the straight's gap is then off too. And an end rounded the wrong way brings
/// the two nearer than the pitch, which DRC flags at the least gap. There both Tracks' ends
/// are chosen together ([`together`]).
fn concentric(
    centre: &[Point],
    points: [&[Point]; 2],
    sides: [Side; 2],
    pitch: impl Into<Pitch>,
    centre_fillets: &[Fillet],
) -> [Vec<Fillet>; 2] {
    let spacing = pitch.into();
    let pitch = spacing.across;
    let lay = |i: usize, beside: &[Fillet]| {
        fillets(centre, points[i], sides[i], pitch, centre_fillets, beside)
    };
    let mut one = lay(0, &[]);
    let mut other = lay(1, &one);
    for i in 0..one.len() {
        let Some(j) = other.iter().position(|b| b.vertex == one[i].vertex) else {
            continue;
        };
        let v = one[i].vertex;
        if v == 0 || points.iter().any(|p| v + 1 >= p.len()) {
            continue;
        }
        let legs = points.map(|p| [(p[v - 1], p[v]), (p[v], p[v + 1])]);
        let ends = straights(points, [&one, &other], [i, j]);
        let pair = [one[i], other[j]];
        let worst = off([&pair[0], &pair[1]], &legs, pitch);
        if worst <= HELD && clears(pair, &ends, spacing) {
            continue;
        }
        // An end two arcs share stays where both have it.
        let free = |arcs: &[Fillet], k: usize| {
            [
                k == 0 || arcs[k - 1].to != arcs[k].from,
                arcs.get(k + 1).is_none_or(|next| next.from != arcs[k].to),
            ]
        };
        let free = [free(&one, i), free(&other, j)];
        match together(pair, &legs, free, spacing, &ends) {
            Some((found, _, true)) => [one[i], other[j]] = found,
            Some((found, now, false)) if now < worst => [one[i], other[j]] = found,
            _ => {}
        }
    }
    for i in 1..one.len() {
        let at = [&one[i - 1], &one[i]].map(|f| other.iter().position(|b| b.vertex == f.vertex));
        let [Some(j), Some(k)] = at else {
            continue;
        };
        if k == j + 1
            && let Some([a, b]) = joint(points, [&one, &other], [i, k], spacing)
        {
            one[i - 1..=i].copy_from_slice(&a);
            other[j..=k].copy_from_slice(&b);
        }
    }
    [one, other]
}

/// Two arcs of each Track that meet end to end, the second ones `arcs[t][at[t]]`, with the
/// point they meet at moved by a nanometre or two, and their far ends with it, so that both
/// corners keep `pitch`: [`together`] moves no end two arcs share. `None` where they keep it
/// as they are, don't meet, or no such points do.
fn joint(
    points: [&[Point]; 2],
    arcs: [&[Fillet]; 2],
    at: [usize; 2],
    pitch: Pitch,
) -> Option<[[Fillet; 2]; 2]> {
    let v = arcs[0][at[0]].vertex;
    let met = |t: usize| {
        let (a, b) = (arcs[t][at[t] - 1], arcs[t][at[t]]);
        a.to == b.from && a.vertex + 1 == b.vertex
    };
    if v < 2 || !(met(0) && met(1)) || points.iter().any(|p| v + 1 >= p.len()) {
        return None;
    }
    let first = [arcs[0][at[0] - 1], arcs[1][at[1] - 1]];
    let second = [arcs[0][at[0]], arcs[1][at[1]]];
    let legs = |v: usize| points.map(|p| [(p[v - 1], p[v]), (p[v], p[v + 1])]);
    let (into, out) = (legs(v - 1), legs(v));
    let before = straights(points, arcs, at.map(|k| k - 1)).map(|e| e[0]);
    let after = straights(points, arcs, at).map(|e| e[1]);
    // Both Tracks round the two corners, nowhere nearer than the pitch.
    let clear = |a: [Fillet; 2], b: [Fillet; 2]| {
        clears_along(
            [&[a[0], b[0]], &[a[1], b[1]]],
            &[[before[0], after[0]], [before[1], after[1]]],
            pitch,
        )
    };
    let even = |f: &[Fillet; 2], legs| off([&f[0], &f[1]], legs, pitch.across) <= HELD;
    if even(&first, &into) && even(&second, &out) && clear(first, second) {
        return None;
    }
    let near = |p: Point| {
        (-REACH..=REACH)
            .flat_map(move |dx| (-REACH..=REACH).map(move |dy| (dx, dy)))
            .map(move |(dx, dy)| {
                (
                    dx * dx + dy * dy,
                    Point::new(Nm(p.x.0 + dx), Nm(p.y.0 + dy)),
                )
            })
    };
    // Where the arcs may meet, the least moved first: a pitch apart there too.
    let across = pitch.across.0 as f64;
    let least = across - if pitch.least { 0.0 } else { HELD };
    let mut meets: Vec<(i64, [Point; 2])> = near(first[0].to)
        .flat_map(|(d, p)| near(first[1].to).map(move |(e, q)| (d + e, [p, q])))
        .filter(|(_, [p, q])| (least..=across + 2.0 * HELD).contains(&length(&[*p, *q])))
        .collect();
    meets.sort_by_key(|(moved, _)| *moved);
    // An end shared with an arc further on stays.
    let free = |t: usize| {
        let k = at[t];
        let start = k < 2 || arcs[t][k - 2].to != arcs[t][k - 1].from;
        let end = (arcs[t].get(k + 1)).is_none_or(|next| next.from != arcs[t][k].to);
        (start, end)
    };
    let free = [free(0), free(1)];
    meets.into_iter().find_map(|(_, m)| {
        let a = [0, 1].map(|t| Fillet {
            to: m[t],
            ..first[t]
        });
        let b = [0, 1].map(|t| Fillet {
            from: m[t],
            ..second[t]
        });
        let ends = [[before[0], m[0]], [before[1], m[1]]];
        let (a, _, held) = together(a, &into, free.map(|(s, _)| [s, false]), pitch, &ends)?;
        if !held {
            return None;
        }
        let ends = [[m[0], after[0]], [m[1], after[1]]];
        let (b, _, held) = together(b, &out, free.map(|(_, e)| [false, e]), pitch, &ends)?;
        (held && clear(a, b)).then_some([[a[0], b[0]], [a[1], b[1]]])
    })
}

/// Where each Track's straight into the corner of its arc `at` starts, as drawn, and its
/// straight out of it runs to.
fn straights(points: [&[Point]; 2], arcs: [&[Fillet]; 2], at: [usize; 2]) -> [[Point; 2]; 2] {
    [0, 1].map(|t| {
        let v = arcs[t][at[t]].vertex;
        let from = (at[t].checked_sub(1).map(|k| arcs[t][k]))
            .filter(|f| f.vertex + 1 == v)
            .map_or(points[t][v - 1], |f| f.to);
        [from, points[t][v + 1]]
    })
}

/// Both Tracks of `centre` ([`rails`]) with an arc at each of its corners `centre_fillets`
/// rounds ([`concentric`]).
///
/// Straights rounded under the pitch may leave the arcs between them no ends that keep it.
/// The corners between the ends are then laid at least the pitch apart, where that keeps it.
pub fn rounded(
    centre: &[Point],
    heading: (i64, i64),
    first: Side,
    pitch: impl Into<Pitch>,
    centre_fillets: &[Fillet],
) -> ([Vec<Point>; 2], [Vec<Fillet>; 2]) {
    let pitch = pitch.into();
    let sides = [first, first.other()];
    let round = |points: [Vec<Point>; 2]| {
        let arcs = concentric(
            centre,
            [&points[0], &points[1]],
            sides,
            pitch,
            centre_fillets,
        );
        let keeps = keep_pitch([&points[0], &points[1]], [&arcs[0], &arcs[1]], pitch);
        ((points, arcs), keeps)
    };
    let (laid, keeps) = round(rails(centre, heading, first, pitch));
    if keeps || pitch.least {
        return laid;
    }
    let least = Pitch {
        least: true,
        ..pitch
    };
    let mut points = rails(centre, heading, first, least);
    for (points, laid) in points.iter_mut().zip(&laid.0) {
        // What leads into the run meets it where it is.
        let last = laid.len() - 1;
        (points[0], points[last]) = (laid[0], laid[last]);
    }
    match round(points) {
        (held, true) => held,
        _ => laid,
    }
}

/// The two Tracks' arcs `pair` at a corner between the straights `legs` (each Track's in and
/// out), their ends moved by a nanometre or two so that they keep `pitch`; `None` where they
/// keep it as they are, or no such ends do.
pub fn regripped(pair: [Fillet; 2], legs: &[[Segment; 2]; 2], pitch: Pitch) -> Option<[Fillet; 2]> {
    let ends = legs.map(|[into, out]| [into.0, out.1]);
    if off([&pair[0], &pair[1]], legs, pitch.across) <= HELD && clears(pair, &ends, pitch) {
        return None;
    }
    together(pair, legs, [[true; 2]; 2], pitch, &ends)
        .filter(|(.., keeps)| *keeps)
        .map(|(arcs, ..)| arcs)
}

/// Whether two Tracks along `points` with arcs `arcs` keep `pitch` round every corner both
/// have an arc at.
fn keep_pitch(points: [&[Point]; 2], arcs: [&[Fillet]; 2], pitch: Pitch) -> bool {
    (arcs[0].iter().enumerate()).all(|(i, f)| {
        let v = f.vertex;
        let Some(j) = arcs[1].iter().position(|b| b.vertex == v) else {
            return true;
        };
        let pair = [*f, arcs[1][j]];
        if v == 0 || points.iter().any(|p| v + 1 >= p.len()) {
            return true;
        }
        let legs = points.map(|p| [(p[v - 1], p[v]), (p[v], p[v + 1])]);
        off([&pair[0], &pair[1]], &legs, pitch.across) <= HELD
            && clears(pair, &straights(points, arcs, [i, j]), pitch)
    })
}

/// How far off the pitch, in nm, two arcs may be held: a nanometre, and millionths of one
/// more where an end is that far off across the pitch.
pub(in crate::route) const HELD: f64 = 1.0 + 1e-3;

/// Whether the two Tracks round a corner, each its straight in from `ends[0]`, its arc of
/// `arcs` and its straight out to `ends[1]`, lie nowhere nearer than `pitch` (by more
/// than [`HELD`] where it is not the least), centre to centre, as DRC measures them.
fn clears(arcs: [Fillet; 2], ends: &[[Point; 2]; 2], pitch: Pitch) -> bool {
    clears_along([&arcs[..1], &arcs[1..]], ends, pitch)
}

/// [`clears`] for Tracks round several corners, each Track's arcs end to end.
fn clears_along(arcs: [&[Fillet]; 2], ends: &[[Point; 2]; 2], pitch: Pitch) -> bool {
    let least = pitch.across.0 as f64 - if pitch.least { 0.0 } else { HELD };
    let pieces = [0, 1].map(|t| {
        let (f, [from, to]) = (arcs[t], ends[t]);
        let line = |from, to| TrackGeometry::Line { from, to };
        let into = line(from, f[0].from);
        let out = line(f[f.len() - 1].to, to);
        (std::iter::once(into).chain(f.iter().map(Fillet::geometry)))
            .chain([out])
            .map(|g| Shape::track(&g, Nm::ZERO))
            .collect::<Vec<_>>()
    });
    pieces[0]
        .iter()
        .all(|a| (pieces[1].iter()).all(|b| a.distance(b) >= least))
}

/// How far off `pitch`, in nm, the two Tracks' arcs at a corner between `legs`, or the
/// straights they end, are at the worst.
fn off(arcs: [&Fillet; 2], legs: &[[Segment; 2]; 2], pitch: Nm) -> f64 {
    off_pitch(arcs, pitch).max(uneven(arcs, legs))
}

/// How far off `pitch`, in nm, the arcs of the two Tracks at a corner are at the worse of
/// their ends, about the first one's centre.
fn off_pitch([a, b]: [&Fillet; 2], pitch: Nm) -> f64 {
    let m = arc_centre(a.from, a.to, a.sweep);
    let from = |p: Point| ((p.x.0 - m.x.0) as f64).hypot((p.y.0 - m.y.0) as f64);
    let gap = |p: Point, q: Point| ((from(p) - from(q)).abs() - pitch.0 as f64).abs();
    gap(a.from, b.from).max(gap(a.to, b.to))
}

/// Where `p` lies off the line of `leg`, in nm: to its left, or 0 for a leg of no length.
fn off_leg(p: Point, (a, b): Segment) -> f64 {
    let (dx, dy) = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
    let l = dx.hypot(dy);
    if l == 0.0 {
        return 0.0;
    }
    ((p.y.0 - a.y.0) as f64 * dx - (p.x.0 - a.x.0) as f64 * dy) / l
}

/// How much further, in nm, one Track's arc of `arcs` ends off its leg than the other's at
/// the worse end, by the legs into and out of the corner on each Track: the gap between the
/// two straights is off by that where the arcs meet them.
fn uneven([a, b]: [&Fillet; 2], legs: &[[Segment; 2]; 2]) -> f64 {
    let start = off_leg(a.from, legs[0][0]) - off_leg(b.from, legs[1][0]);
    let end = off_leg(a.to, legs[0][1]) - off_leg(b.to, legs[1][1]);
    start.abs().max(end.abs())
}

/// The two Tracks' arcs `pair` at a corner between `legs` (each Track's in and out) with the
/// ends that are `free` (each arc's start and end) moved within [`REACH`] of their legs, so
/// that both have one centre and the arcs and the straights they end keep `pitch` within
/// [`HELD`], and never under it where it is the least ([`clears`], the straights running
/// to `ends`): those nearest
/// their legs, or where no ends do, those least off it. With how far off it they are
/// ([`off`]) and whether they keep it; `None` where no ends share a centre.
fn together(
    pair: [Fillet; 2],
    legs: &[[Segment; 2]; 2],
    free: [[bool; 2]; 2],
    pitch: Pitch,
    ends: &[[Point; 2]; 2],
) -> Option<([Fillet; 2], f64, bool)> {
    // The points an end may take, with how far each is off the leg, squared, and a little
    // for how far it is moved along it.
    let near = |p: Point, leg: Segment, free: bool| -> Vec<(Point, f64)> {
        if !free {
            return vec![(p, 0.0)];
        }
        let (dx, dy) = (
            (leg.1.x.0 - leg.0.x.0) as f64,
            (leg.1.y.0 - leg.0.y.0) as f64,
        );
        let l = dx.hypot(dy).max(1.0);
        let off = off_leg(p, leg);
        let on = (p.x.0 as f64 + off * dy / l, p.y.0 as f64 - off * dx / l);
        let (x, y) = (on.0.round() as i64, on.1.round() as i64);
        (-REACH..=REACH)
            .flat_map(|dx| (-REACH..=REACH).map(move |dy| Point::new(Nm(x + dx), Nm(y + dy))))
            .map(|q| {
                let along = (q.x.0 as f64 - on.0).hypot(q.y.0 as f64 - on.1);
                (q, off_leg(q, leg).powi(2) + 1e-3 * along)
            })
            .collect()
    };
    type About = BTreeMap<(i64, i64), Vec<(Fillet, f64)>>;
    let [ones, others]: [About; 2] = [0, 1].map(|i| {
        let mut about = About::new();
        let ends = near(pair[i].to, legs[i][1], free[i][1]);
        for (from, d) in near(pair[i].from, legs[i][0], free[i][0]) {
            for &(to, e) in &ends {
                if from != to {
                    let m = arc_centre(from, to, pair[i].sweep);
                    let arc = Fillet {
                        from,
                        to,
                        ..pair[i]
                    };
                    about.entry((m.x.0, m.y.0)).or_default().push((arc, d + e));
                }
            }
        }
        about
    });
    // In millionths, so that ties a turn makes stay ties.
    let fine = |v: f64| (v * 1e6).round() as i64;
    let mut held: Vec<(i64, [Fillet; 2], f64)> = Vec::new();
    let mut least: Option<([Fillet; 2], f64, (i64, i64))> = None;
    for (m, arcs) in &ones {
        for (a, d) in arcs {
            for (b, e) in others.get(m).into_iter().flatten() {
                let worst = off([a, b], legs, pitch.across);
                if worst <= HELD {
                    held.push((fine(d + e), [*a, *b], worst));
                } else if held.is_empty() {
                    let key = (fine(worst), fine(d + e));
                    if least.is_none_or(|(_, _, k)| key < k) {
                        least = Some(([*a, *b], worst, key));
                    }
                }
            }
        }
    }
    held.sort_by_key(|(cost, ..)| *cost);
    let clear = held.iter().find(|(_, arcs, _)| clears(*arcs, ends, pitch));
    if let Some(&(_, arcs, worst)) = clear {
        return Some((arcs, worst, true));
    }
    held.first()
        .map(|&(_, arcs, worst)| (arcs, worst, false))
        .or(least.map(|(arcs, worst, _)| (arcs, worst, false)))
}

/// The arcs of the Track on `side` of `centre` (its corners as [`rail`] gives them,
/// `points`), one at each corner the centreline has an arc at (`centre_fillets`, as
/// `arcs::fit` makes them): concentric with the centreline's, its radius less half the
/// pitch on the inside of the turn and more on the outside, from and to where the
/// centreline arc's radii cross the Track.
///
/// The ends are rounded to the nanometre so that the arc's centre, as an Arc Track works it
/// out from its ends and sweep, is the one integer centre all three share, and each end is
/// as near the radius as can be: so the gap holds within a nanometre. An arc that starts
/// where the one before it ends on the centreline starts at that same point.
///
/// `beside` is the other Track's arcs, once laid. Each Track's end may lie over half a
/// nanometre off its radius, the two ways; where that would leave the gap more than a
/// nanometre off, this Track's end is rounded against the other's instead.
fn fillets(
    centre: &[Point],
    points: &[Point],
    side: Side,
    pitch: Nm,
    centre_fillets: &[Fillet],
    beside: &[Fillet],
) -> Vec<Fillet> {
    let half = pitch.0 as f64 / 2.0;
    let f = |p: Point| (p.x.0 as f64, p.y.0 as f64);
    let mut out: Vec<Fillet> = Vec::new();
    let mut previous: Option<(&Fillet, Point)> = None;
    for c in centre_fillets {
        let i = c.vertex;
        if i == 0 || i + 1 >= centre.len() || i >= points.len() {
            continue;
        }
        let (a, v, b) = (f(centre[i - 1]), f(centre[i]), f(centre[i + 1]));
        let unit = |p: (f64, f64), q: (f64, f64)| {
            let (dx, dy) = (q.0 - p.0, q.1 - p.1);
            let l = dx.hypot(dy);
            (dx / l, dy / l)
        };
        let (u_in, u_out) = (unit(a, v), unit(v, b));
        let theta =
            (u_in.0 * u_out.1 - u_in.1 * u_out.0).atan2(u_in.0 * u_out.0 + u_in.1 * u_out.1);
        let tan = (theta.abs() / 2.0).tan();
        if tan.is_nan() || tan <= 0.0 {
            continue;
        }
        let along = |p: Point| (f(p).0 - v.0).hypot(f(p).1 - v.1);
        let radius = (along(c.from) + along(c.to)) / 2.0 / tan;
        // Towards the centre from each leg: left of the leg on a left turn.
        let towards = |u: (f64, f64)| {
            if theta > 0.0 {
                (-u.1, u.0)
            } else {
                (u.1, -u.0)
            }
        };
        let (n_in, n_out) = (towards(u_in), towards(u_out));
        let t = radius * tan;
        let exact = (
            v.0 - u_in.0 * t + n_in.0 * radius,
            v.1 - u_in.1 * t + n_in.1 * radius,
        );
        let middle = Point::new(Nm(exact.0.round() as i64), Nm(exact.1.round() as i64));
        let inner = (theta > 0.0) == (side == Side::Left);
        let r = if inner { radius - half } else { radius + half };
        if r <= 0.0 {
            continue;
        }
        // About the centre of the other Track's arc, where rounding left it off this one.
        let other = beside.iter().find(|f| f.vertex == i);
        let middle = other.map_or(middle, |o| arc_centre(o.from, o.to, o.sweep));
        let m = f(middle);
        let ideal = |n: (f64, f64)| (m.0 - n.0 * r, m.1 - n.1 * r);
        // Arcs that meet on the centreline meet on the Track too, also where a click
        // between them stays a corner of no turn.
        let shared = previous
            .filter(|(p, _)| p.vertex < i && p.to == c.from)
            .map(|(_, at)| at);
        // Where an end will close up onto the corner beside it (`close_up`), the straight
        // on past that corner ends at the arc's end instead: off that straight's line is
        // off the gap as much as off the radius is.
        let rounded = |v: usize| centre_fillets.iter().any(|f| f.vertex == v);
        let closing = |v: usize, ideal: (f64, f64)| {
            let p = points[v];
            let near = (p.x.0 as f64 - ideal.0)
                .abs()
                .max((p.y.0 as f64 - ideal.1).abs())
                <= super::CLOSE_UP as f64;
            near && !rounded(v)
        };
        let before =
            (i >= 2 && closing(i - 1, ideal(n_in))).then(|| (points[i - 2], points[i - 1]));
        let after = (i + 2 < points.len() && closing(i + 1, ideal(n_out)))
            .then(|| (points[i + 1], points[i + 2]));
        // The radii that keep the pitch from the other Track's arc as it is laid.
        let across = if inner { -pitch.0 } else { pitch.0 } as f64;
        let level =
            other.map(|o| [o.from, o.to].map(|p| (f(p).0 - m.0).hypot(f(p).1 - m.1) + across));
        let (from, to) = ends(
            middle,
            (r, level),
            (ideal(n_in), ideal(n_out)),
            (before, after),
            c.sweep,
            shared,
        );
        let fillet = Fillet {
            vertex: i,
            from,
            to,
            sweep: c.sweep,
            radius: Nm(r.round() as i64),
        };
        out.push(fillet);
        previous = Some((c, to));
    }
    out
}

/// A tie-break between whole-nanometre points that a mirror or quarter turn about the
/// origin keeps: the point nearer the origin, by `|x| + |y|` then the larger of the two.
fn outward(p: Point) -> (i64, i64) {
    let (x, y) = (p.x.0.abs(), p.y.0.abs());
    (x + y, x.max(y))
}

/// A straight piece by its two ends.
type Segment = (Point, Point);

/// How far, in nm each way, an arc's end may move off its ideal place to land on the
/// whole nanometre nearest its radius.
pub(super) const REACH: i64 = 2;

/// The whole-nanometre ends of an arc of radius `r` about `middle`, near the ideal ends
/// `from` and `to`: of the points within [`REACH`] of each, the pair whose arc an Arc
/// Track centres on `middle` (or nearest it, where a `shared` start leaves none), both as
/// near the radius as can be. `lines` are, for each
/// end that will close up onto the corner beside it, the straight on past that corner,
/// whose end it becomes: such an end is as near that line as the radius too. `shared`
/// fixes the start. `level`, where given, is the radius at each end that keeps the pitch
/// from the other Track's: where the nearest pair is over a nanometre off it at either
/// end, the nearest that isn't, if there is one.
fn ends(
    middle: Point,
    (r, level): (f64, Option<[f64; 2]>),
    (from, to): ((f64, f64), (f64, f64)),
    lines: (Option<Segment>, Option<Segment>),
    sweep: Millideg,
    shared: Option<Point>,
) -> (Point, Point) {
    let around = |p: (f64, f64)| -> Vec<Point> {
        let (x, y) = (p.0.round() as i64, p.1.round() as i64);
        let mut out = vec![Point::new(Nm(x), Nm(y))];
        for dx in -REACH..=REACH {
            for dy in -REACH..=REACH {
                if (dx, dy) != (0, 0) {
                    out.push(Point::new(Nm(x + dx), Nm(y + dy)));
                }
            }
        }
        out
    };
    let m = (middle.x.0 as f64, middle.y.0 as f64);
    // Off the radius is off the straight piece's line too, as an end is where the arc
    // meets it on the tangent; along the tangent costs only as a tie-break.
    let radius = |p: Point| (p.x.0 as f64 - m.0).hypot(p.y.0 as f64 - m.1);
    let radial = |p: Point| (radius(p) - r).abs();
    let uneven = |s: Point, e: Point| {
        level.is_some_and(|[a, b]| {
            let start = shared.is_none() && (radius(s) - a).abs() > 1.0;
            start || (radius(e) - b).abs() > 1.0
        })
    };
    let along =
        |p: Point, ideal: (f64, f64)| 1e-3 * (p.x.0 as f64 - ideal.0).hypot(p.y.0 as f64 - ideal.1);
    // Off the line of the straight a closed-up end is the end of, if it is one.
    let off = |p: Point, line: Option<Segment>| {
        line.map_or(0.0, |(a, b)| {
            let (dx, dy) = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
            let l = dx.hypot(dy);
            if l == 0.0 {
                return 0.0;
            }
            ((p.x.0 - a.x.0) as f64 * dy - (p.y.0 - a.y.0) as f64 * dx).abs() / l
        })
    };
    let starts = match shared {
        Some(p) => vec![p],
        None => around(from),
    };
    let ends = around(to);
    let rounded = (starts[0], ends[0]);
    // In millionths of a nanometre, so that ties a turn or mirror makes stay ties.
    let fine = |v: f64| (v * 1e6).round() as i64;
    type Key = (i64, bool, i64, (i64, i64), (i64, i64));
    let mut best: Option<((Point, Point), Key)> = None;
    for &s in &starts {
        for &e in &ends {
            if s == e {
                continue;
            }
            let centre = arc_centre(s, e, sweep);
            let (dx, dy) = (centre.x.0 - middle.x.0, centre.y.0 - middle.y.0);
            let astray = dx * dx + dy * dy;
            let (a, b) = (
                radial(s).max(off(s, lines.0)),
                radial(e).max(off(e, lines.1)),
            );
            let cost = 2.0 * a.max(b) + a + b + along(s, from) + along(e, to);
            let key = (astray, uneven(s, e), fine(cost), outward(s), outward(e));
            if best.is_none_or(|(_, k)| key < k) {
                best = Some(((s, e), key));
            }
        }
    }
    best.map_or(rounded, |(pair, _)| pair)
}

/// The distance in nm between segments `a`-`b` and `c`-`d`.
pub fn segment_distance(a: Point, b: Point, c: Point, d: Point) -> f64 {
    let f = |p: Point| (p.x.0 as f64, p.y.0 as f64);
    let (a, b, c, d) = (f(a), f(b), f(c), f(d));
    let orient = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| {
        (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
    };
    let (o1, o2, o3, o4) = (
        orient(a, b, c),
        orient(a, b, d),
        orient(c, d, a),
        orient(c, d, b),
    );
    if o1 * o2 < 0.0 && o3 * o4 < 0.0 {
        return 0.0;
    }
    let to = |p: (f64, f64), s: (f64, f64), e: (f64, f64)| {
        let (dx, dy) = (e.0 - s.0, e.1 - s.1);
        let l2 = dx * dx + dy * dy;
        let t = if l2 == 0.0 {
            0.0
        } else {
            (((p.0 - s.0) * dx + (p.1 - s.1) * dy) / l2).clamp(0.0, 1.0)
        };
        (p.0 - s.0 - t * dx).hypot(p.1 - s.1 - t * dy)
    };
    to(a, c, d)
        .min(to(b, c, d))
        .min(to(c, a, b))
        .min(to(d, a, b))
}
