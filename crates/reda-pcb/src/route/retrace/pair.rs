//! Retrace for a Differential Pair (`pcb.diff_pair.retrace`): each coupled stretch
//! laid again about its own centreline at the pair's `preferred` width and gap for its
//! Layer.
//!
//! - **What is coupled.** A stretch whose gap is in the pair's window, as everywhere else.
//!   A retrace mostly runs after the rule or an impedance target moved, when the copper's
//!   gap may be outside the new window, so a stretch also counts where the two Tracks run
//!   beside each other for ten of their pitches or more, no further apart than two and a
//!   half of the new pitch, and so does a shorter one at the same gap ([`counts`]).
//! - **A body** is a run of coupled stretches on one centreline: where the gap changed at a
//!   Rule Area's edge, the stretches either side of the jog are one body, laid as one.
//! - **Rule Areas**. A body is cut where an edge
//!   changes the pair's width or gap. Both Tracks break where they cross the edge, and the
//!   gap changes by a symmetric 45° jog just inside the tighter side, as the pair Tool lays
//!   it.
//! - **Its ends.** The Lead-in, or other uncoupled piece, a Track goes on into keeps its
//!   line, and the corner between them moves along it. Where the Track goes straight on, or
//!   ends there (on a Pad, say), it steps from that point to its new line at 45°. Uncoupled
//!   copper at the stretch's old width takes its new one with it, as the pair Tool lays a
//!   Lead-in at the pair's width; at another width (a neck, say) it keeps it.
//! - **Arc corners** stay arcs about one centre, at the radius the pair's middle has.
//! - Locked Tracks stay, and so does a Track coupled with one.

use std::collections::BTreeSet;

use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{DiffPair, PcbDocument, Track, TrackGeometry, TuningPattern, Uuid};

use super::{patterned, placeholder};
use crate::copper::Copper;
use crate::diff_pair::coupling::{Windows, window};
use crate::drag::Plan;
use crate::route::arcs::{self, Fillet, Part};
use crate::route::bends::{self, Bend};
use crate::route::coupled::{self, Stretch};
use crate::route::pair::rails::{self, Pitch, Side};
use crate::route::pair::{PairSizing, edges, least_gap, sized_in, start};
use crate::route::smooth_tracks::{joins_itself, line_through};
use crate::route::smoothing::micro_segment;
use crate::rules::place::{Areas, Place};

/// How many of its pitches a stretch outside the coupling window runs to count as coupled.
const LONG: f64 = 10.0;

/// The widest such a stretch may be, in the pair's new pitches.
const WIDE: f64 = 2.5;

/// How near, in nm, two gaps are the same gap.
const SAME_GAP: f64 = 1_000.0;

/// How far, in nm, whole-nanometre corners put copper off where it would be.
const ROUNDED: f64 = 4.0;

/// An arc that turns this far (radians) or more has no corner to stand for it, and ends a
/// line.
const CORNER: f64 = 3.0;

/// The most pitches between two stretches of one body: a jog.
const JOG: f64 = 4.0;

type V = (f64, f64);

fn xy(p: Point) -> V {
    (p.x.0 as f64, p.y.0 as f64)
}

fn sub(a: Point, b: Point) -> V {
    ((a.x.0 - b.x.0) as f64, (a.y.0 - b.y.0) as f64)
}

fn dot(a: V, b: V) -> f64 {
    a.0 * b.0 + a.1 * b.1
}

fn cross(a: V, b: V) -> f64 {
    a.0 * b.1 - a.1 * b.0
}

fn dist(a: Point, b: Point) -> f64 {
    let d = sub(b, a);
    d.0.hypot(d.1)
}

fn unit(from: Point, to: Point) -> Option<V> {
    let (d, l) = (sub(to, from), dist(from, to));
    (l > 0.0).then(|| (d.0 / l, d.1 / l))
}

/// How far apart, centre to centre, the pieces `a` and `b` are where they run beside each
/// other, at the end of that nearest `p`; `None` where they don't, or are not parallel.
/// Measured to the longer one's line, whose direction its whole-nanometre ends fix the more
/// finely.
fn across(a: [Point; 2], b: [Point; 2], p: Point) -> Option<f64> {
    let (long, short) = if dist(a[0], a[1]) >= dist(b[0], b[1]) {
        (a, b)
    } else {
        (b, a)
    };
    let (u, w) = (unit(long[0], long[1])?, unit(short[0], short[1])?);
    if cross(u, w).abs() > 1e-3 {
        return None;
    }
    let along = |p: Point| dot(u, sub(p, long[0]));
    let [s, t] = short.map(along);
    let (lo, hi) = (s.min(t).max(0.0), s.max(t).min(dist(long[0], long[1])));
    if hi - lo <= ROUNDED {
        return None;
    }
    let x = along(p).clamp(lo, hi);
    let off = short.map(|q| cross(u, sub(q, long[0])));
    Some((off[0] + (x - s) / (t - s) * (off[1] - off[0])).abs())
}

/// How far apart two Tracks of a pair are, centre to centre, where they run beside each
/// other, two straight ones or two arcs about one centre: the least and the most of it.
fn apart(a: &TrackGeometry, b: &TrackGeometry) -> Option<[f64; 2]> {
    let (p, q) = match (a.arc(), b.arc()) {
        (None, None) => {
            let ((from, to), (c, d)) = (a.ends(), b.ends());
            let at = |p: Point| across([from, to], [c, d], p);
            (at(from)?, at(to)?)
        }
        (Some(m), Some(n)) => {
            let off = (m.centre[0] - n.centre[0]).hypot(m.centre[1] - n.centre[1]);
            if off > ROUNDED {
                return None;
            }
            let radius = |p: Point| (xy(p).0 - m.centre[0]).hypot(xy(p).1 - m.centre[1]);
            let (from, to) = b.ends();
            let at = |p: Point| (radius(p) - m.radius).abs();
            (at(from), at(to))
        }
        _ => return None,
    };
    Some([p.min(q), p.max(q)])
}

/// The whole-nanometre point nearest the lines `on` (each a point and a unit direction),
/// then nearest `ideal`, of those round it.
fn nearest(ideal: V, on: &[(Point, V)]) -> Point {
    let (rx, ry) = (ideal.0.round() as i64, ideal.1.round() as i64);
    let fine = |v: f64| (v * 1e4).round() as i64;
    (-2..=2)
        .flat_map(|dx| (-2..=2).map(move |dy| Point::new(Nm(rx + dx), Nm(ry + dy))))
        .min_by_key(|&p| {
            let off = (on.iter())
                .map(|&(q, u)| cross(u, sub(p, q)).abs())
                .fold(0.0, f64::max);
            let near = (xy(p).0 - ideal.0).hypot(xy(p).1 - ideal.1);
            (fine(off), fine(near))
        })
        .expect("points round it")
}

/// Where the line through `p` along unit `u` meets the one through `q` along unit `w`;
/// `None` where they are parallel, or nearly.
fn meet(p: Point, u: V, q: Point, w: V) -> Option<Point> {
    let den = cross(u, w);
    if den.abs() < 0.02 {
        return None;
    }
    let t = cross(sub(q, p), w) / den;
    let ideal = (xy(p).0 + u.0 * t, xy(p).1 + u.1 * t);
    Some(nearest(ideal, &[(p, u), (q, w)]))
}

/// A line of Tracks from joint to joint, as corners.
#[derive(Clone, Debug)]
struct Line {
    /// Its Tracks in order, each running the way the line does.
    tracks: Vec<Track>,
    points: Vec<Point>,
    bends: Vec<Bend>,
    /// The straight Track on each of its segments, by index; `None` where two arcs meet.
    on: Vec<Option<usize>>,
}

/// Every line of unlocked Tracks of `net` (locked ones too with `locked`), but Tuning
/// Patterns' segments.
fn lines(copper: &Copper, pcb: &PcbDocument, net: Uuid, locked: bool) -> Vec<Line> {
    let owned = patterned(pcb);
    let given: BTreeSet<Uuid> = pcb
        .tracks()
        .filter(|t| t.net == Some(net) && (locked || !t.locked) && !owned.contains(&t.uuid))
        .filter(|t| (t.geometry.arc()).is_none_or(|a| a.sweep.abs() < CORNER))
        .map(|t| t.uuid)
        .collect();
    let mut taken = BTreeSet::new();
    let mut out = Vec::new();
    for &track in &given {
        if taken.contains(&track) {
            continue;
        }
        let through = line_through(copper, pcb, &given, track, true);
        taken.extend(through.tracks.iter().copied());
        if through.points.first() == through.points.last() || joins_itself(pcb, &through) {
            continue;
        }
        let mut at = through.points[0];
        let tracks: Vec<Track> = (through.tracks.iter())
            .map(|&uuid| {
                let mut t = pcb.track(uuid).expect("a given Track").clone();
                if t.geometry.ends().0 != at {
                    t.geometry = bends::reversed(&t.geometry);
                }
                at = t.geometry.ends().1;
                t
            })
            .collect();
        let laid: Vec<TrackGeometry> = tracks.iter().map(|t| t.geometry).collect();
        let (points, bends) = bends::corners(&laid, CORNER);
        // Each straight Track lies on one segment, in order.
        let mut on = vec![None; points.len().saturating_sub(1)];
        let mut j = 0;
        for (k, g) in laid.iter().enumerate() {
            if g.arc().is_some() {
                continue;
            }
            let (a, b) = g.ends();
            let lies = |j: usize| {
                let Some(u) = unit(points[j], points[j + 1]) else {
                    return false;
                };
                let off = |p: Point| cross(u, sub(p, points[j])).abs();
                let along = |p: Point| dot(u, sub(p, points[j]));
                off(a) <= ROUNDED
                    && off(b) <= ROUNDED
                    && along(a) >= -ROUNDED
                    && along(b) <= dist(points[j], points[j + 1]) + ROUNDED
                    && along(b) > along(a)
            };
            if let Some(found) = (j..on.len()).find(|&j| lies(j)) {
                on[found] = Some(k);
                j = found + 1;
            }
        }
        out.push(Line {
            tracks,
            points,
            bends,
            on,
        });
    }
    out
}

impl Line {
    /// The width of segment `j`'s Track, or where two arcs meet on it the arc's into it.
    fn width(&self, j: usize) -> Nm {
        if let Some(k) = self.on[j] {
            return self.tracks[k].width;
        }
        let arc = self.bends.iter().find(|b| b.first == j || b.first == j + 1);
        arc.and_then(|b| self.arc_track(b))
            .map_or(self.tracks[0].width, |t| t.width)
    }

    fn arc_track(&self, bend: &Bend) -> Option<&Track> {
        self.tracks.iter().find(|t| t.geometry == bend.arc)
    }

    /// The arc at corner `i`.
    fn bend(&self, i: usize) -> Option<&Bend> {
        self.bends.iter().find(|b| b.first == i)
    }
}

/// A line with the points the coupled stretches split it at.
#[derive(Clone, Debug)]
struct Split {
    line: Line,
    points: Vec<Point>,
    /// Each point's corner on the line; `None` for a split.
    corner: Vec<Option<usize>>,
    /// Each segment's segment on the line.
    segment: Vec<usize>,
}

impl Split {
    fn new(line: Line, points: Vec<Point>) -> Split {
        let mut corner = vec![Some(0)];
        let mut segment = Vec::new();
        let mut o = 0;
        for &p in &points[1..] {
            segment.push(o);
            if o + 1 < line.points.len() && p == line.points[o + 1] {
                o += 1;
                corner.push(Some(o));
            } else {
                corner.push(None);
            }
        }
        Split {
            line,
            points,
            corner,
            segment,
        }
    }

    fn bend(&self, i: usize) -> Option<&Bend> {
        self.line.bend(self.corner[i]?)
    }

    fn width(&self, j: usize) -> Nm {
        self.line.width(self.segment[j])
    }
}

/// A run of coupled stretches on one centreline.
#[derive(Clone, Debug)]
struct Body {
    /// Its first and last corner on each line, in that line's own direction.
    ranges: [[usize; 2]; 2],
    centre: Vec<Point>,
    /// The radius the pair's middle has at each corner of the centreline that is an arc.
    radii: Vec<Option<f64>>,
    /// The side of the centreline the first line runs on.
    side: Side,
    /// The second line runs the first's way.
    forward: bool,
    pitch: f64,
}

impl Body {
    /// Its centreline and its arcs' radii without the points it goes straight on through:
    /// where a Track is broken, and turns nowhere.
    fn without_breaks(&self) -> (Vec<Point>, Vec<Option<f64>>) {
        let (mut centre, mut radii) = (vec![self.centre[0]], vec![self.radii[0]]);
        for i in 1..self.centre.len() {
            let (from, at) = (centre[centre.len() - 1], self.centre[i]);
            let turns = self.centre.get(i + 1).is_none_or(|&to| {
                unit(from, to).is_none_or(|u| {
                    cross(u, sub(at, from)).abs() > ROUNDED
                        || dot(u, sub(at, from)) <= 0.0
                        || dot(u, sub(to, at)) <= 0.0
                })
            });
            if turns || self.radii[i].is_some() {
                centre.push(at);
                radii.push(self.radii[i]);
            }
        }
        (centre, radii)
    }
}

/// Two lines of a pair's Nets and the bodies they run coupled in.
#[derive(Clone, Debug)]
pub struct Coupled {
    pair: Uuid,
    layer: Uuid,
    lines: [Split; 2],
    bodies: Vec<Body>,
}

/// Whether a coupled stretch counts (see the module docs): its gap is in its window on one
/// of its pieces, or it is long enough at a gap near enough the new one.
struct Found {
    stretch: Stretch,
    /// Each piece's gap, as its Tracks may change width at one pitch.
    gaps: Vec<f64>,
    in_window: bool,
    long: bool,
    near: bool,
}

/// The stretches of `found` that count as coupled.
fn counts(found: Vec<Found>) -> Vec<Stretch> {
    let gaps: Vec<f64> = (found.iter())
        .filter(|f| f.long && f.near)
        .flat_map(|f| f.gaps.iter().copied())
        .collect();
    let same = |f: &Found| (gaps.iter()).any(|g| f.gaps.iter().any(|h| (g - h).abs() <= SAME_GAP));
    found
        .into_iter()
        .filter(|f| f.in_window || same(f))
        .map(|f| f.stretch)
        .collect()
}

/// Whether a pair pattern's two Tracks run at another pitch than the pair's rule gives
/// where they are, by more than their whole-nanometre corners are off.
pub fn pattern_off_gap(pcb: &PcbDocument, pattern: &TuningPattern) -> bool {
    let (Some(partner), Some(pair)) = (&pattern.partner, pcb.diff_pair_of_net(pattern.net)) else {
        return false;
    };
    let areas = edges::areas(pcb);
    pattern.path.iter().any(|g| {
        let TrackGeometry::Line { from, to } = *g else {
            return false;
        };
        let middle = rails::midpoint([from, to]);
        // The partner's line beside it: the parallel one nearest its middle.
        let pitch = (partner.path.iter())
            .filter_map(|h| match *h {
                TrackGeometry::Line { from: a, to: b } if start::parallel(from, to, a, b) => {
                    Some(rails::segment_distance(middle, middle, a, b))
                }
                _ => None,
            })
            .min_by(f64::total_cmp);
        let on = areas.at(middle);
        let (width, gap) = sized_in(pcb, pair, pattern.layer, &on, &PairSizing::default());
        pitch.is_some_and(|p| (p - (width + gap).0 as f64).abs() > SAME_GAP)
    })
}

/// Every two lines of `pair`'s unlocked Tracks that run coupled.
pub fn coupled(copper: &Copper, pcb: &PcbDocument, pair: &DiffPair) -> Vec<Coupled> {
    coupled_among(copper, pcb, pair, false)
}

/// The Tracks of `pair` that run coupled over some of their length, locked or not.
pub fn coupled_tracks(copper: &Copper, pcb: &PcbDocument, pair: &DiffPair) -> BTreeSet<Uuid> {
    coupled_among(copper, pcb, pair, true)
        .iter()
        .flat_map(|c| (0..c.bodies.len()).flat_map(|k| c.tracks(k)))
        .collect()
}

/// The locked Tracks of `pair` in a coupled stretch that retracing leaves as they are, and
/// the Tracks coupled with them, sorted.
pub fn locked_tracks(copper: &Copper, pcb: &PcbDocument, pair: &DiffPair) -> Vec<Uuid> {
    let all = coupled_tracks(copper, pcb, pair);
    all.into_iter()
        .filter(|&t| pcb.track(t).is_some_and(|t| t.locked))
        .collect()
}

fn coupled_among(
    copper: &Copper,
    pcb: &PcbDocument,
    pair: &DiffPair,
    locked: bool,
) -> Vec<Coupled> {
    let areas = edges::areas(pcb);
    let ours = lines(copper, pcb, pair.positive, locked);
    let theirs = lines(copper, pcb, pair.negative, locked);
    let mut found = Vec::new();
    for a in &ours {
        let layer = a.tracks[0].layer;
        let pitch = |on: &[Uuid]| {
            let (width, gap) = sized_in(pcb, pair, layer, on, &PairSizing::default());
            (width + gap).0 as f64
        };
        for b in theirs.iter().filter(|b| b.tracks[0].layer == layer) {
            let widest = (a.tracks.iter().chain(&b.tracks))
                .map(|t| t.width.0 as f64)
                .fold(0.0, f64::max);
            let widest_window = Windows::new(pcb, pair, layer).widest() + widest;
            let wide = std::iter::once(vec![])
                .chain(areas.uuids().map(|a| vec![a]))
                .map(|on| WIDE * pitch(&on))
                .fold(0.0, f64::max);
            // Tracks may differ in width along a line: found by pitch, judged by gap.
            let find = |reach: f64| {
                let (mut pa, mut pb) = (a.points.clone(), b.points.clone());
                let stretches = coupled::find(&mut pa, &mut pb, Nm::ZERO, &|_| (1.0, reach));
                let (sa, sb) = (Split::new(a.clone(), pa), Split::new(b.clone(), pb));
                let judged = stretches
                    .into_iter()
                    .map(|stretch| {
                        let across = stretch.pitch.0 as f64;
                        let bs = stretch.b_indices();
                        let mut judged = Found {
                            gaps: Vec::new(),
                            in_window: false,
                            long: rails::length(&stretch.centre) >= LONG * across,
                            near: false,
                            stretch,
                        };
                        // Each piece where it is: a Track is broken at a Rule Area's edge,
                        // so it may be of two widths at one pitch.
                        for (i, w) in judged.stretch.centre.windows(2).enumerate() {
                            let on = areas.at(rails::midpoint([w[0], w[1]]));
                            let half = (sa.width(judged.stretch.a[0] + i)
                                + sb.width(bs[i].min(bs[i + 1])))
                            .0 as f64
                                / 2.0;
                            let gap = across - half;
                            if gap <= 0.0 {
                                continue;
                            }
                            let (_, hi) = window(pcb, pair, Place { layer, areas: &on });
                            judged.gaps.push(gap);
                            judged.in_window |= gap <= hi;
                            judged.near |= across <= WIDE * pitch(&on);
                        }
                        judged
                    })
                    .collect();
                ([sa, sb], counts(judged))
            };
            // First as wide as a stretch may be, then only as wide as one that counts is, so
            // a Track further off is never taken for the one beside.
            let (_, counted) = find(wide.max(widest_window));
            let widest = (counted.iter())
                .map(|s| s.pitch.0 as f64 + SAME_GAP)
                .fold(widest_window, f64::max);
            let (lines, counted) = find(widest);
            let bodies = bodies(&lines, counted);
            if !bodies.is_empty() {
                found.push(Coupled {
                    pair: pair.uuid,
                    layer,
                    lines,
                    bodies,
                });
            }
        }
    }
    found
}

/// `stretches` as bodies, those either side of a jog joined.
fn bodies(lines: &[Split; 2], stretches: Vec<Stretch>) -> Vec<Body> {
    let mut found: Vec<Body> = stretches
        .into_iter()
        .filter_map(|s| body(lines, &s))
        .collect();
    found.sort_by_key(|b| b.ranges[0]);
    let mut out: Vec<Body> = Vec::new();
    let mut i = 0;
    while i < found.len() {
        let mut now = found[i].clone();
        let mut next = i + 1;
        // Between two breaks at a slanted edge lies a short stretch at a pitch of its own.
        while let Some((j, joined)) = (next..found.len().min(next + 3))
            .find_map(|j| Some((j, joined(lines, &now, &found[j])?)))
        {
            now = joined;
            next = j + 1;
        }
        out.push(now);
        i = next;
    }
    out
}

fn body(lines: &[Split; 2], s: &Stretch) -> Option<Body> {
    let bs = s.b_indices();
    let radii = (0..s.centre.len())
        .map(|i| {
            if i == 0 || i + 1 == s.centre.len() {
                return Some(None);
            }
            let radius = |b: &Bend| b.arc.arc().map(|a| a.radius);
            match (lines[0].bend(s.a[0] + i), lines[1].bend(bs[i])) {
                (None, None) => Some(None),
                (Some(a), Some(b)) => Some(Some((radius(a)? + radius(b)?) / 2.0)),
                // An arc beside a sharp corner: no one shape for both.
                _ => None,
            }
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Body {
        ranges: [s.a, [s.b[0].min(s.b[1]), s.b[0].max(s.b[1])]],
        centre: s.centre.clone(),
        radii,
        side: s.side,
        forward: s.b[0] < s.b[1],
        pitch: s.pitch.0 as f64,
    })
}

/// `one` and `two`, further along, as one body: their centrelines on one line with no more
/// than a jog between.
fn joined(lines: &[Split; 2], one: &Body, two: &Body) -> Option<Body> {
    let n = one.centre.len();
    let (from, to) = (one.centre[n - 2], two.centre[1]);
    let (end, start) = (one.centre[n - 1], two.centre[0]);
    let u = unit(from, to)?;
    let on = |p: Point| cross(u, sub(p, from)).abs() <= ROUNDED;
    let between = dot(u, sub(start, end));
    let ordered = if one.forward {
        one.ranges[1][1] <= two.ranges[1][0]
    } else {
        two.ranges[1][1] <= one.ranges[1][0]
    };
    let ranges = [
        [one.ranges[0][0], two.ranges[0][1]],
        [
            one.ranges[1][0].min(two.ranges[1][0]),
            one.ranges[1][1].max(two.ranges[1][1]),
        ],
    ];
    let gaps = [
        [one.ranges[0][1], two.ranges[0][0]],
        if one.forward {
            [one.ranges[1][1], two.ranges[1][0]]
        } else {
            [two.ranges[1][1], one.ranges[1][0]]
        },
    ];
    let sharp =
        || (lines.iter().zip(gaps)).all(|(line, [a, b])| (a..=b).all(|i| line.bend(i).is_none()));
    let joins = one.side == two.side
        && one.forward == two.forward
        && ordered
        && on(end)
        && on(start)
        && (-ROUNDED..=JOG * one.pitch.max(two.pitch)).contains(&between)
        && dot(u, sub(end, from)) > 0.0
        && dot(u, sub(to, start)) > 0.0
        && sharp();
    joins.then(|| Body {
        ranges,
        centre: [&one.centre[..n - 1], &two.centre[1..]].concat(),
        radii: [&one.radii[..n - 1], &two.radii[1..]].concat(),
        side: one.side,
        forward: one.forward,
        pitch: one.pitch.max(two.pitch),
    })
}

/// One Track of a body laid again, in its line's direction.
#[derive(Clone, Debug)]
struct Rail {
    points: Vec<Point>,
    /// Each segment's width.
    widths: Vec<Nm>,
    /// The arcs, by point.
    fillets: Vec<Option<Fillet>>,
}

impl Rail {
    fn reversed(mut self) -> Rail {
        self.points.reverse();
        self.widths.reverse();
        self.fillets.reverse();
        for f in self.fillets.iter_mut().flatten() {
            std::mem::swap(&mut f.from, &mut f.to);
            f.sweep = Millideg(-f.sweep.0);
        }
        self
    }
}

/// The arc of radius `radius` at `at` between the legs from `before` and to `after`;
/// `None` where a leg has no room for it.
fn fillet(vertex: usize, [before, at, after]: [Point; 3], radius: f64) -> Option<Fillet> {
    let theta = arcs::turn(before, at, after)?;
    let reach = radius * (theta.abs() / 2.0).tan();
    if reach > dist(before, at) + ROUNDED || reach > dist(at, after) + ROUNDED {
        return None;
    }
    let (into, out) = (unit(before, at)?, unit(at, after)?);
    let p = xy(at);
    Some(Fillet {
        vertex,
        from: nearest((p.0 - into.0 * reach, p.1 - into.1 * reach), &[(at, into)]),
        to: nearest((p.0 + out.0 * reach, p.1 + out.1 * reach), &[(at, out)]),
        sweep: Millideg((theta.to_degrees() * 1000.0).round() as i64),
        radius: Nm(radius.round() as i64),
    })
}

/// A step sideways by `across` nm: how far along it goes at 45°, or, where that would be a
/// micro-segment, far enough not to be one.
fn step(across: f64, micro: f64) -> f64 {
    if across * std::f64::consts::SQRT_2 > micro + 2.0 {
        across
    } else {
        2.0 * micro.max(1_000.0)
    }
}

/// A part of a body between two edges: its corners on the centreline, and its values.
struct Stage {
    corners: std::ops::RangeInclusive<usize>,
    width: Nm,
    pitch: Pitch,
}

impl Coupled {
    /// How many bodies the two lines have.
    pub fn len(&self) -> usize {
        self.bodies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bodies.is_empty()
    }

    /// The Tracks that body `k` runs along, sorted.
    pub fn tracks(&self, k: usize) -> Vec<Uuid> {
        let mut out = BTreeSet::new();
        for (split, [i, j]) in self.lines.iter().zip(self.bodies[k].ranges) {
            for s in i..j {
                if let Some(t) = split.line.on[split.segment[s]] {
                    out.insert(split.line.tracks[t].uuid);
                }
                if s > i
                    && let Some(t) = split.bend(s).and_then(|b| split.line.arc_track(b))
                {
                    out.insert(t.uuid);
                }
            }
        }
        out.into_iter().collect()
    }

    /// Whether some body is not at the gap the pair's rule gives where it starts.
    pub fn off_gap(&self, pcb: &PcbDocument) -> bool {
        let Some(pair) = pcb.diff_pair(self.pair) else {
            return false;
        };
        let areas = edges::areas(pcb);
        self.bodies.iter().any(|b| {
            let on = areas.at(rails::midpoint([b.centre[0], b.centre[1]]));
            let (_, gap) = sized_in(pcb, pair, self.layer, &on, &PairSizing::default());
            let half = |l: usize| self.lines[l].width(b.ranges[l][0]).0 as f64 / 2.0;
            (b.pitch - half(0) - half(1) - gap.0 as f64).abs() > SAME_GAP
        })
    }

    /// Every Track of the two lines.
    pub fn all_tracks(&self) -> impl Iterator<Item = Uuid> + '_ {
        (self.lines.iter()).flat_map(|l| l.line.tracks.iter().map(|t| t.uuid))
    }

    /// The two lines with the bodies `which` laid again at the pair's `preferred` width and
    /// gap: `None` where one can't be laid (no room between its corners for a jog, say).
    /// The plan is empty where the copper is that already.
    pub fn plan(&self, pcb: &PcbDocument, which: &[usize]) -> Option<Plan> {
        let rails: Vec<(usize, [Rail; 2])> = (which.iter())
            .filter(|&&k| !self.settled(pcb, k))
            .map(|&k| Some((k, self.lay(pcb, &self.bodies[k])?)))
            .collect::<Option<_>>()?;
        if rails.is_empty() {
            return Some(Plan::default());
        }
        let pair = pcb.diff_pair(self.pair)?;
        let areas = edges::areas(pcb);
        let ruled = |p: Point| {
            let on = areas.at(p);
            sized_in(pcb, pair, self.layer, &on, &PairSizing::default()).0
        };
        let mut plan = Plan::default();
        let mut news = Vec::new();
        for (l, split) in self.lines.iter().enumerate() {
            let mut own: Vec<([usize; 2], Rail)> = (rails.iter())
                .map(|(k, r)| (self.bodies[*k].ranges[l], r[l].clone()))
                .collect();
            own.sort_by_key(|(range, _)| *range);
            slide(split, &mut own);
            let micro = micro_segment(pcb, split.line.tracks[0].net).0 as f64;
            news.push(line_again(split, &own, micro, &ruled)?);
        }
        if let [one, other] = &mut news[..] {
            self.hold_arcs(pcb, one, other);
            self.hold(pcb, one, other);
        }
        let same = (self.lines.iter().zip(&news)).all(|(split, new)| {
            split.line.tracks.len() == new.len()
                && (split.line.tracks.iter().zip(new)).all(|(t, (g, w))| {
                    let ((a, b), (c, d)) = (t.geometry.ends(), g.ends());
                    t.width == *w
                        && t.geometry.arc().is_some() == g.arc().is_some()
                        && dist(a, c) <= ROUNDED
                        && dist(b, d) <= ROUNDED
                })
        });
        if !same {
            for (split, new) in self.lines.iter().zip(news) {
                write(&mut plan, &split.line, new);
            }
        }
        Some(plan)
    }

    /// Whether body `k` is at the pair's `preferred` width and gap already, everywhere: such
    /// a one stays as it is. Laid again its corners could each be a few nanometres off where
    /// they are, or many along a shallow turn, and a retrace never come to rest.
    fn settled(&self, pcb: &PcbDocument, k: usize) -> bool {
        let Some(pair) = pcb.diff_pair(self.pair) else {
            return false;
        };
        let areas = edges::areas(pcb);
        let value = |on: &[Uuid]| {
            let (width, gap) = sized_in(pcb, pair, self.layer, on, &PairSizing::default());
            (width, gap, least_gap(pcb, pair.uuid, self.layer, on))
        };
        let ours = self.tracks(k);
        // Each Track of the body, at the width for where all of it lies, with the Rule Areas
        // its middle is in.
        let held = |t: &Track| -> Option<(TrackGeometry, Vec<Uuid>)> {
            let (from, to) = t.geometry.ends();
            let on = areas.at(rails::midpoint([from, to]));
            let now = value(&on);
            let parts = areas.split_segment(from, to);
            let same = parts.iter().all(|(on, ..)| value(on) == now);
            (same && now.0 == t.width).then_some((t.geometry, on))
        };
        let [one, other] = [0, 1].map(|l| {
            (self.lines[l].line.tracks.iter())
                .filter(|t| ours.contains(&t.uuid))
                .map(held)
                .collect::<Option<Vec<_>>>()
        });
        let (Some(one), Some(other)) = (one, other) else {
            return false;
        };
        one.iter().all(|(a, on)| {
            let (width, gap, floor) = value(on);
            let pitch = Pitch::of(width, gap, floor);
            let across_all = (other.iter().filter(|(_, at)| at == on))
                .filter_map(|(b, _)| apart(a, b))
                .collect::<Vec<_>>();
            // Beside its partner, the nearest; beside nothing, it is in a jog.
            let nearest = across_all.into_iter().min_by(|x, y| x[0].total_cmp(&y[0]));
            nearest.is_none_or(|[near, far]| {
                let (near, far) = (near - pitch.across.0 as f64, far - pitch.across.0 as f64);
                if pitch.least {
                    near >= -1e-6 && far <= std::f64::consts::SQRT_2 + 1e-3
                } else {
                    ((near + far) / 2.0).abs() <= rails::HELD
                }
            })
        })
    }

    /// Moves the ends of two arcs about one corner by a nanometre or two where they are off
    /// the pair's pitch: at a corner where a body ends, each Track's arc is made again on
    /// its own.
    fn hold_arcs(
        &self,
        pcb: &PcbDocument,
        one: &mut [(TrackGeometry, Nm)],
        other: &mut [(TrackGeometry, Nm)],
    ) {
        let Some(pair) = pcb.diff_pair(self.pair) else {
            return;
        };
        let areas = edges::areas(pcb);
        // Arc `k` of a line with its centre, and the straights either side of it.
        let arc = |pieces: &[(TrackGeometry, Nm)], k: usize| {
            let straight = |k: usize| {
                let (g, _) = pieces.get(k)?;
                g.arc().is_none().then(|| g.ends())
            };
            let (g, width) = pieces[k];
            let TrackGeometry::Arc { from, to, sweep } = g else {
                return None;
            };
            let arc = g.arc()?;
            let fillet = Fillet {
                vertex: 0,
                from,
                to,
                sweep,
                radius: Nm(arc.radius.round() as i64),
            };
            let legs = [straight(k.checked_sub(1)?)?, straight(k + 1)?];
            Some((fillet, legs, arc.centre, width))
        };
        for i in 0..one.len() {
            let Some((a, mine, m, width)) = arc(one, i) else {
                continue;
            };
            let on = areas.at(a.from);
            let (w, gap) = sized_in(pcb, pair, self.layer, &on, &PairSizing::default());
            if w != width {
                continue;
            }
            let floor = least_gap(pcb, pair.uuid, self.layer, &on);
            let pitch = Pitch::of(w, gap, floor);
            for j in 0..other.len() {
                let Some((b, theirs, n, _)) = arc(other, j).filter(|(.., w)| *w == width) else {
                    continue;
                };
                let apart = (a.radius.0 - b.radius.0).abs() - pitch.across.0;
                if (m[0] - n[0]).hypot(m[1] - n[1]) > ROUNDED || apart.abs() > ROUNDED as i64 {
                    continue;
                }
                // The second line may run the other way.
                let forward = (a.sweep.0 > 0) == (b.sweep.0 > 0);
                let turned = |f: Fillet| Fillet {
                    from: f.to,
                    to: f.from,
                    sweep: Millideg(-f.sweep.0),
                    ..f
                };
                let (b, theirs) = if forward {
                    (b, theirs)
                } else {
                    let [into, out] = theirs;
                    (turned(b), [(out.1, out.0), (into.1, into.0)])
                };
                if let Some([a, b]) = rails::regripped([a, b], &[mine, theirs], pitch) {
                    grip(one, i, a);
                    grip(other, j, if forward { b } else { turned(b) });
                }
                break;
            }
        }
    }

    /// Moves the joints of `other` by a nanometre or two where a straight piece beside one
    /// of `one` is more than a nanometre off the pair's pitch there, or under the least: where a
    /// Track breaks at a Rule Area's edge, steps to its new line or meets its Lead-in, its
    /// points are rounded without regard to the other Track's.
    fn hold(
        &self,
        pcb: &PcbDocument,
        one: &[(TrackGeometry, Nm)],
        other: &mut [(TrackGeometry, Nm)],
    ) {
        let Some(pair) = pcb.diff_pair(self.pair) else {
            return;
        };
        let areas = edges::areas(pcb);
        let micro = micro_segment(pcb, Some(pair.positive)).0 as f64;
        let line = |g: &TrackGeometry| g.arc().is_none().then(|| g.ends());
        // The pieces of `one` beside a piece of `other` at the pair's pitch, with it.
        let beside = |&(ref g, width): &(TrackGeometry, Nm)| -> Vec<([Point; 2], Pitch)> {
            let Some((a, b)) = line(g) else {
                return Vec::new();
            };
            let on = areas.at(rails::midpoint([a, b]));
            let (w, gap) = sized_in(pcb, pair, self.layer, &on, &PairSizing::default());
            let floor = least_gap(pcb, pair.uuid, self.layer, &on);
            let pitch = Pitch::of(w, gap, floor);
            if w != width {
                return Vec::new();
            }
            (one.iter().filter(|(_, w)| *w == width))
                .filter_map(|(g, _)| line(g))
                .filter(|&(c, d)| {
                    across([a, b], [c, d], a)
                        .is_some_and(|x| (x - pitch.across.0 as f64).abs() <= ROUNDED)
                })
                .map(|(c, d)| ([c, d], pitch))
                .collect()
        };
        for k in 1..other.len() {
            let (Some((from, at)), Some((_, to))) = (line(&other[k - 1].0), line(&other[k].0))
            else {
                continue;
            };
            let pieces = [(from, beside(&other[k - 1])), (to, beside(&other[k]))];
            // How far off the pitch the two pieces are at a joint at `p`, the worse of them:
            // under it counts for more than any distance over it.
            let off = |p: Point| {
                (pieces.iter())
                    .flat_map(|(far, near)| near.iter().map(move |(c, pitch)| (far, c, pitch)))
                    .filter_map(|(&far, &c, pitch)| {
                        Some((across([p, far], c, p)? - pitch.across.0 as f64, pitch.least))
                    })
                    .map(|(over, least)| {
                        if least && over < -1e-6 {
                            10.0 - over
                        } else {
                            over.abs()
                        }
                    })
                    .fold(0.0, f64::max)
            };
            if off(at) <= 1.0 {
                continue;
            }
            let on = areas.at(at);
            let long = |p: Point| (pieces.iter()).all(|&(far, _)| dist(p, far) > micro + 1.0);
            let found = (-2..=2)
                .flat_map(|dx| (-2..=2).map(move |dy| (dx, dy)))
                .map(|(dx, dy)| Point::new(Nm(at.x.0 + dx), Nm(at.y.0 + dy)))
                .filter(|&p| p == at || areas.at(p) == on && long(p))
                .min_by_key(|&p| ((off(p) * 1e4).round() as i64, (dist(p, at) * 1e4) as i64));
            if let Some(p) = found {
                other[k - 1].0 = TrackGeometry::Line { from, to: p };
                other[k].0 = TrackGeometry::Line { from: p, to };
            }
        }
    }

    /// Both Tracks of `body` at the pair's values, each in its line's direction.
    fn lay(&self, pcb: &PcbDocument, body: &Body) -> Option<[Rail; 2]> {
        let pair = pcb.diff_pair(self.pair)?;
        let areas = edges::areas(pcb);
        let value = |on: &[Uuid]| {
            let (width, gap) = sized_in(pcb, pair, self.layer, on, &PairSizing::default());
            let floor = least_gap(pcb, pair.uuid, self.layer, on);
            (width, Pitch::of(width, gap, floor))
        };
        let micro = micro_segment(pcb, Some(pair.positive)).0 as f64;
        let (mut centre, mut radii) = (&body.centre, &body.radii);
        let mut staged = stages(&areas, centre, &value);
        let straight;
        if (staged.as_ref()).is_none_or(|(_, breaks)| !breaks.is_empty()) {
            // The Tracks break anew where they cross the edge: where they were broken is no
            // corner.
            straight = body.without_breaks();
            (centre, radii) = (&straight.0, &straight.1);
            staged = stages(&areas, centre, &value);
        }
        let (stages, breaks) = staged?;
        let n = centre.len();
        let mut fillets = Vec::new();
        for (i, radius) in radii.iter().enumerate() {
            if let Some(radius) = *radius {
                let corner = [centre[i - 1], centre[i], centre[i + 1]];
                // The inner Track's arc is no smaller than half its width, as the pair Tool
                // lays it: a wider gap leaves it less. Grown to that where the legs have
                // room, else the corner is sharp.
                let least = (stages.iter().find(|s| s.corners.contains(&i)))
                    .map_or(0.0, |s| (s.pitch.across + s.width).0 as f64 / 2.0);
                if radius >= least - ROUNDED {
                    fillets.push(fillet(i, corner, radius)?);
                } else {
                    fillets.extend(fillet(i, corner, least));
                }
            }
        }
        // Both Tracks along the whole centreline at each stage's pitch: only the corners in
        // the stage are used, so each keeps the line it has across an edge.
        let sides = [body.side, body.side.other()];
        let laid: Vec<[(Vec<Point>, Vec<Fillet>); 2]> = stages
            .iter()
            .map(|s| {
                let ([a, b], [fa, fb]) =
                    rails::rounded(centre, (1, 0), body.side, s.pitch, &fillets);
                [(a, fa), (b, fb)]
            })
            .collect();
        let mut out = Vec::new();
        for (l, &side) in sides.iter().enumerate() {
            let mut rail = Rail {
                points: vec![laid[0][l].0[0]],
                widths: Vec::new(),
                fillets: vec![None],
            };
            // The centreline's piece each of the Track's lies along.
            let mut along = Vec::new();
            let mut put = |p: Point, width: Nm, f: Option<Fillet>, segment: usize| {
                along.push(segment);
                rail.points.push(p);
                rail.widths.push(width);
                rail.fillets.push(f);
            };
            for (k, stage) in stages.iter().enumerate() {
                let (points, arcs) = &laid[k][l];
                for i in stage.corners.clone() {
                    let arc = arcs.iter().find(|f| f.vertex == i).copied();
                    if arc.is_none() && fillets.iter().any(|f| f.vertex == i) {
                        return None;
                    }
                    put(points[i], stage.width, arc, i - 1);
                }
                let (Some(&(at, segment)), Some(next)) = (breaks.get(k), stages.get(k + 1)) else {
                    continue;
                };
                let (p, q) = (centre[segment], centre[segment + 1]);
                let heading = (q.x.0 - p.x.0, q.y.0 - p.y.0);
                let u = unit(p, q)?;
                let wide = if stage.pitch.across < next.pitch.across {
                    next.pitch
                } else {
                    stage.pitch
                };
                let on = rails::rail(&[at], heading, side, body.side, wide)[0];
                let beyond = |a: &[Uuid]| {
                    let (width, pitch) = value(a);
                    (width, pitch.across) == (next.width, next.pitch.across)
                };
                // Where the edge runs along the Track, or misses it, the break is square to the
                // centreline's.
                let edge =
                    edges::crossing(&areas, (at, on), heading, wide.across, beyond).unwrap_or(on);
                // The jog, on the tighter side.
                let change = (stage.pitch.across.0 - next.pitch.across.0) as f64 / 2.0;
                if change == 0.0 {
                    put(edge, stage.width, None, segment);
                    continue;
                }
                let (tight, way) = if change > 0.0 {
                    (k + 1, 1.0)
                } else {
                    (k, -1.0)
                };
                let line = laid[tight][l].0[segment];
                let far = dot(u, sub(edge, line)) + way * step(change.abs(), micro);
                let ideal = (xy(line).0 + u.0 * far, xy(line).1 + u.1 * far);
                let level = nearest(ideal, &[(line, u)]);
                if change > 0.0 {
                    put(edge, stage.width, None, segment);
                    put(level, next.width, None, segment);
                } else {
                    put(level, stage.width, None, segment);
                    put(edge, stage.width, None, segment);
                }
            }
            let last = stages.last().expect("a stage");
            put(laid[stages.len() - 1][l].0[n - 1], last.width, None, n - 2);
            // Every piece runs the way the centreline does there, or it has no room.
            let runs = |w: &[Point], segment: usize| match (
                unit(centre[segment], centre[segment + 1]),
                unit(w[0], w[1]),
            ) {
                (Some(u), Some(v)) => dot(u, v) > 0.6,
                _ => false,
            };
            if !(rail.points.windows(2).zip(along)).all(|(w, segment)| runs(w, segment)) {
                return None;
            }
            out.push(if l == 1 && !body.forward {
                rail.reversed()
            } else {
                rail
            });
        }
        out.try_into().ok()
    }
}

/// Puts arc `k` of `pieces` at `arc`, the straights either side of it to its ends.
fn grip(pieces: &mut [(TrackGeometry, Nm)], k: usize, arc: Fillet) {
    pieces[k].0 = arc.geometry();
    if let TrackGeometry::Line { to, .. } = &mut pieces[k - 1].0 {
        *to = arc.from;
    }
    if let TrackGeometry::Line { from, .. } = &mut pieces[k + 1].0 {
        *from = arc.to;
    }
}

/// `centre` in stages where the pair's `value` changes, and each change: where on the
/// centreline, and on which segment. `None` where a corner lies on an edge.
#[allow(
    clippy::type_complexity,
    reason = "the stages and what is between them"
)]
fn stages(
    areas: &Areas,
    centre: &[Point],
    value: &dyn Fn(&[Uuid]) -> (Nm, Pitch),
) -> Option<(Vec<Stage>, Vec<(Point, usize)>)> {
    let mut breaks = Vec::new();
    let mut values = Vec::new();
    for (i, w) in centre.windows(2).enumerate() {
        for (on, from, _) in areas.split_segment(w[0], w[1]) {
            let now = value(&on);
            match values.last_mut() {
                None => values.push(now),
                // The same width and gap go on, held from the least gap if it is that on
                // either side.
                Some((width, pitch)) if (*width, pitch.across) == (now.0, now.1.across) => {
                    pitch.least |= now.1.least;
                }
                Some(_) if from == w[0] => return None,
                Some(_) => {
                    values.push(now);
                    breaks.push((from, i));
                }
            }
        }
    }
    let mut out = Vec::new();
    let mut from = 1;
    for (k, (width, pitch)) in values.into_iter().enumerate() {
        let to = breaks.get(k).map_or(centre.len() - 2, |(_, i)| *i);
        out.push(Stage {
            corners: std::ops::RangeInclusive::new(from, to),
            width,
            pitch,
        });
        from = to + 1;
    }
    Some((out, breaks))
}

/// The corners of a line being laid again, each segment's width, and each corner's arc with
/// the width of its Track.
#[derive(Default)]
struct Builder {
    points: Vec<Point>,
    widths: Vec<Nm>,
    arcs: Vec<(Fillet, Nm)>,
}

impl Builder {
    /// Goes on to `p`, `width` wide on the way.
    fn to(&mut self, p: Point, width: Nm) {
        if self.points.last() == Some(&p) {
            return;
        }
        if !self.points.is_empty() {
            self.widths.push(width);
        }
        self.points.push(p);
    }

    fn arc(&mut self, f: Fillet, width: Nm) {
        let vertex = self.points.len() - 1;
        self.arcs.push((Fillet { vertex, ..f }, width));
    }
}

/// How a body's Track joins what is before it on its line (in the direction walked): the
/// points from the last one kept, which it says to keep or not, to the Track's own line.
struct Join {
    /// The neighbour's far end goes too: the corner had no room on it.
    swallows: bool,
    /// The points the Track starts with, in place of its first.
    start: Vec<Point>,
}

/// Joins the Track that starts `first` and goes on to `second` to the line's corner `at`,
/// where the body started, with `before` the corner before it, if the line has one.
fn join(before: Option<Point>, at: Point, [first, second]: [Point; 2], micro: f64) -> Option<Join> {
    let u = unit(first, second)?;
    let off = |p: Point| cross(u, sub(p, first));
    let ahead = |p: Point| dot(u, sub(second, p));
    let kept = |start: Vec<Point>| Join {
        swallows: false,
        start,
    };
    if off(at).abs() <= ROUNDED / 2.0 && ahead(at) > micro {
        return Some(kept(vec![at]));
    }
    let neighbour = before.and_then(|b| Some((b, unit(b, at)?)));
    let meets = neighbour.and_then(|(b, w)| Some((b, w, meet(b, w, first, u)?)));
    let (from, swallows) = match meets {
        Some((b, w, corner)) => {
            if dot(w, sub(corner, b)) > micro && ahead(corner) > micro {
                return Some(kept(vec![corner]));
            }
            // Past the neighbour's far end: from there instead.
            (b, true)
        }
        None => (at, false),
    };
    let along = dot(u, sub(from, first)) + step(off(from).abs(), micro);
    let ideal = (xy(first).0 + u.0 * along, xy(first).1 + u.1 * along);
    let level = nearest(ideal, &[(first, u)]);
    (ahead(level) > micro).then(|| Join {
        swallows,
        start: vec![from, level],
    })
}

/// Takes each Track of `rails` on to the corners its first and last straights run between:
/// where the other Track turns off and this one goes straight on, the whole straight moves
/// to the new line, with no jog back. Two bodies on one straight, on one new line, meet.
fn slide(split: &Split, rails: &mut [([usize; 2], Rail)]) {
    let last = split.points.len() - 1;
    let corner = |i: usize| split.corner[i].is_some();
    // The point of the rail that ends at `on`, from `back`, beside the line's point `to`,
    // going from `from`. The longer of the two has the truer direction.
    let beside = |[back, on]: [Point; 2], from: usize, to: usize| {
        let (a, b) = (split.points[from], split.points[to]);
        let u = if dist(a, b) > dist(back, on) {
            unit(a, b)?
        } else {
            unit(back, on)?
        };
        let along = dot(u, sub(b, on));
        let p = xy(on);
        Some(nearest((p.0 + u.0 * along, p.1 + u.1 * along), &[(on, u)]))
    };
    for k in 0..rails.len() {
        let [start, end] = rails[k].0;
        let floor = if k == 0 { 0 } else { rails[k - 1].0[1] };
        let to = (0..=start).rev().find(|&i| corner(i)).unwrap_or(0);
        if to < start
            && to >= floor
            && let Some(p) = beside([rails[k].1.points[1], rails[k].1.points[0]], start, to)
        {
            rails[k].1.points[0] = p;
            rails[k].0[0] = to;
        }
        let n = rails[k].1.points.len();
        let tail = [rails[k].1.points[n - 2], rails[k].1.points[n - 1]];
        let ceiling = rails.get(k + 1).map_or(last, |r| r.0[0]);
        let to = (end..=last).find(|&i| corner(i)).unwrap_or(last);
        if to == end {
            continue;
        }
        if to <= ceiling {
            if let Some(p) = beside(tail, end, to) {
                rails[k].1.points[n - 1] = p;
                rails[k].0[1] = to;
            }
        } else if ceiling > end
            && let Some(p) = beside(tail, end, ceiling)
            && dist(p, rails[k + 1].1.points[0]) <= ROUNDED
        {
            rails[k].1.points[n - 1] = rails[k + 1].1.points[0];
            rails[k].0[1] = ceiling;
        }
    }
}

/// Each segment's width once the bodies are laid as `rails`: the uncoupled copper either side
/// of one, as far as it has the body's old width there and the pair's width is `ruled` the
/// body's new one, takes that. Past a Rule Area's edge it is another body's, or none.
fn widths(split: &Split, rails: &[([usize; 2], Rail)], ruled: &dyn Fn(Point) -> Nm) -> Vec<Nm> {
    let n = split.points.len() - 1;
    let mut out: Vec<Option<Nm>> = vec![None; n];
    let coupled = |j: usize| rails.iter().any(|(r, _)| (r[0]..r[1]).contains(&j));
    for ([from, to], rail) in rails {
        let (from, to) = (*from, *to);
        let follow = |j: usize, was: usize, now: Nm| {
            !coupled(j)
                && split.width(j) == split.width(was)
                && ruled(rails::midpoint([split.points[j], split.points[j + 1]])) == now
        };
        let (first, last) = (rail.widths[0], rail.widths[rail.widths.len() - 1]);
        for j in (to..n).take_while(|&j| follow(j, to - 1, last)) {
            out[j] = Some(last);
        }
        for j in (0..from).rev().take_while(|&j| follow(j, from, first)) {
            out[j] = out[j].or(Some(first));
        }
    }
    (out.into_iter().enumerate())
        .map(|(j, w)| w.unwrap_or_else(|| split.width(j)))
        .collect()
}

/// The copper of `split`'s line with the Tracks `rails` in place of its corners in their
/// ranges.
fn line_again(
    split: &Split,
    rails: &[([usize; 2], Rail)],
    micro: f64,
    ruled: &dyn Fn(Point) -> Nm,
) -> Option<Vec<(TrackGeometry, Nm)>> {
    let mut out = Builder::default();
    let last = split.points.len() - 1;
    let widths = widths(split, rails, ruled);
    let ends_at = |i: usize| rails.iter().any(|(r, _)| r[1] == i);
    let starts_at = |i: usize| rails.iter().any(|(r, _)| r[0] == i);
    // The corner at `i` as it is, and its arc.
    let keep = |out: &mut Builder, i: usize| {
        // A split between two pieces that both stay is no corner.
        if split.corner[i].is_none() {
            return;
        }
        let before = i.saturating_sub(1);
        let width = widths[before];
        out.to(split.points[i], width);
        if let Some(b) = split.bend(i) {
            let arc = b.arc.arc();
            let (from, to) = b.arc.ends();
            let TrackGeometry::Arc { sweep, .. } = b.arc else {
                return;
            };
            let f = Fillet {
                vertex: 0,
                from,
                to,
                sweep,
                radius: Nm(arc.map_or(0, |a| a.radius.round() as i64)),
            };
            let width = (split.line.arc_track(b).map(|t| t.width))
                .filter(|&w| w != split.width(before))
                .unwrap_or(width);
            out.arc(f, width);
        }
    };
    // Corners whose arc has to be made again at the new corner, by place.
    let mut again: Vec<(Point, f64, Nm)> = Vec::new();
    let mut i = 0;
    let mut start: Option<Vec<Point>> = None;
    while i <= last {
        let Some((k, (range, rail))) = rails.iter().enumerate().find(|(_, (r, _))| r[0] == i)
        else {
            if !ends_at(i) {
                keep(&mut out, i);
            }
            i += 1;
            continue;
        };
        let first = rail.widths[0];
        let n = rail.points.len();
        // The start: the corner made with the body before, or a join onto what is there.
        let from = match start.take() {
            Some(points) => points,
            None => {
                let before = (i > 0).then(|| split.points[i - 1]);
                let j = join(
                    before,
                    split.points[i],
                    [rail.points[0], rail.points[1]],
                    micro,
                )?;
                if j.swallows {
                    // The neighbour's own far corner is the first point, with no arc.
                    if split.bend(i - 1).is_some() || ends_at(i - 1) {
                        return None;
                    }
                }
                if let Some(b) = split.bend(i) {
                    let [corner] = j.start[..] else { return None };
                    again.push((corner, b.arc.arc()?.radius, first));
                }
                j.start
            }
        };
        for (x, &p) in from.iter().enumerate() {
            let width = if x > 0 || i == 0 {
                first
            } else {
                widths[i - 1]
            };
            out.to(p, width);
        }
        for x in 1..n - 1 {
            out.to(rail.points[x], rail.widths[x - 1]);
            if let Some(f) = rail.fillets[x] {
                out.arc(f, rail.widths[x - 1]);
            }
        }
        // The end, the same way seen from the other side.
        let end = range[1];
        let width = rail.widths[n - 2];
        let (tail, before_tail) = (rail.points[n - 1], rail.points[n - 2]);
        if starts_at(end) {
            let (_, next) = &rails[k + 1];
            let (u, w) = (
                unit(before_tail, tail)?,
                unit(next.points[0], next.points[1])?,
            );
            // Two on one line meet anywhere on it.
            let straight = tail == next.points[0] && cross(u, w).abs() < 0.02;
            let corner = if straight {
                tail
            } else {
                meet(tail, u, next.points[0], w)?
            };
            if dot(u, sub(corner, before_tail)) <= micro
                || dot(w, sub(next.points[1], corner)) <= micro
            {
                return None;
            }
            out.to(corner, width);
            start = Some(vec![corner]);
            if let Some(b) = split.bend(end) {
                again.push((corner, b.arc.arc()?.radius, width));
            }
            i = end;
            continue;
        }
        let after = (end < last).then(|| split.points[end + 1]);
        let j = join(after, split.points[end], [tail, before_tail], micro)?;
        if j.swallows && (split.bend(end + 1).is_some() || starts_at(end + 1)) {
            return None;
        }
        if let Some(b) = split.bend(end) {
            let [corner] = j.start[..] else { return None };
            again.push((corner, b.arc.arc()?.radius, width));
        }
        for &p in j.start.iter().rev() {
            out.to(p, width);
        }
        i = end + 1;
    }
    for (corner, radius, width) in again {
        let at = out.points.iter().position(|&p| p == corner)?;
        if at == 0 || at + 1 == out.points.len() {
            return None;
        }
        let legs = [out.points[at - 1], corner, out.points[at + 1]];
        out.arcs.push((fillet(at, legs, radius)?, width));
    }
    out.arcs.sort_by_key(|(f, _)| f.vertex);
    let fillets: Vec<Fillet> = out.arcs.iter().map(|(f, _)| *f).collect();
    let old: BTreeSet<(Point, Point)> = (split.line.tracks.iter())
        .map(|t| t.geometry.ends())
        .collect();
    let mut pieces = Vec::new();
    for (part, g) in arcs::pieces(&out.points, &fillets) {
        let (a, b) = g.ends();
        let width = match part {
            Part::Segment(i) => {
                // An arc past its leg's end would run back; a short piece is a fault.
                let way = unit(out.points[i], out.points[i + 1])?;
                let new = !old.contains(&(a, b));
                if dot(way, sub(b, a)) <= 0.0 || new && dist(a, b) <= micro {
                    return None;
                }
                out.widths[i]
            }
            Part::Corner(i) => out.arcs.iter().find(|(f, _)| f.vertex == i)?.1,
        };
        pieces.push((g, width));
    }
    Some(pieces)
}

/// Writes `new`, the copper of `line`, into `plan`: a Track whose piece is still there keeps
/// it; the line's others take the other pieces in order, a straight a straight and an arc an
/// arc; the rest are new, and Tracks left over go.
fn write(plan: &mut Plan, line: &Line, new: Vec<(TrackGeometry, Nm)>) {
    let mut free: Vec<&Track> = line.tracks.iter().collect();
    let mut left = Vec::new();
    for (g, w) in new {
        match (free.iter()).position(|t| t.geometry == g && t.width == w) {
            Some(i) => {
                free.remove(i);
            }
            None => left.push((g, w)),
        }
    }
    for (geometry, width) in left {
        let arc = geometry.arc().is_some();
        match (free.iter()).position(|t| t.geometry.arc().is_some() == arc) {
            Some(i) => plan.modified.push(Track {
                geometry,
                width,
                ..free.remove(i).clone()
            }),
            None => plan.created.push(Track {
                uuid: placeholder(plan.created.len()),
                locked: false,
                geometry,
                width,
                ..line.tracks[0].clone()
            }),
        }
    }
    plan.deleted.extend(free.iter().map(|t| t.uuid));
}
