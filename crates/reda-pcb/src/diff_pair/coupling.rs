//! Coupled and uncoupled stretches of a Differential Pair.
//!
//! A stretch of one Net's Track is coupled where a Track of the other Net runs beside it
//! on the same Layer, parallel or as a concentric arc, with an edge-to-edge gap between
//! the pair's `gap.min` and `gap.max`. Everything else is uncoupled: Pad escapes, splits,
//! and a stretch whose gap is above `gap.max`. Coupling is derived from the geometry and
//! never stored.
//!
//! Two Tracks with another of the pair's Tracks running between them are not beside each
//! other there: across a U narrower than two pitches, the inner Track's own Net runs
//! between it and the other Net's far leg ([`Beside::behind`]). Every gap in the window
//! counts, so where a pair jogs sideways by less than the window's slack, the pieces
//! before and after the jog that face each other are coupled at the gap they really have.
//!
//! Inside Rule Areas the gap window is the one where the two Tracks face each other,
//! so a stretch at an area's narrower gap counts as
//! coupled. At an edge where the pair's width or gap changes, the router takes the change
//! by a short symmetric jog just inside the tighter side, which counts as coupled: an
//! uncoupled stretch of a straight Track that lies wholly within twice the pair's pitch of
//! such an edge is coupled ([`jog_zone`]).

use reda_model::geom::{Nm, Point, arc_centre};
use reda_model::{DiffPair, PcbDocument, RuleField, Track, TrackGeometry, Uuid};

use crate::rules::clearance_between_in;
use crate::rules::pair::pair_value_in;
use crate::rules::place::{Areas, Place, common, middle};
use crate::rules::track_width_range_in;
use reda_model::RuleKind;

/// With no `gap.max`, a stretch is coupled up to `gap.preferred` plus this much; with
/// neither, up to the gap the pair must keep (`gap.min`, else the clearance) plus this
/// much.
pub const GAP_TOLERANCE: Nm = Nm(25_000);

/// Two Tracks are parallel when the sine of the angle between them is at most this.
const PARALLEL: f64 = 1e-3;

/// Two arcs are concentric when their centres are at most this far apart, in nm, plus what
/// rounding puts each centre off by ([`centre_error`]).
const CONCENTRIC: f64 = 2.0;

/// The furthest apart two arcs' centres may be whatever their rounding, in nm.
const CONCENTRIC_MAX: f64 = 1_000.0;

/// How much turn, in radians, two arcs must share to run beside each other: more than the
/// sliver that arcs of neighbouring corners seem to share.
const SHARED: f64 = 1e-4;

/// Slack on the gap window for rounding, in nm.
pub const SLACK: f64 = 1.0;

/// One Net of a pair: its routed length and the part of it that is uncoupled.
#[derive(Clone, Debug, PartialEq)]
pub struct NetCoupling {
    pub net: Uuid,
    /// The total length of the Net's Tracks, in nm.
    pub length: f64,
    /// The total length of the Net's Tracks that is not coupled, in nm.
    pub uncoupled: f64,
    /// The Net's Tracks with an uncoupled stretch, in Track order.
    pub uncoupled_tracks: Vec<Uuid>,
}

/// The coupling of the pair's positive Net, then its negative Net.
pub fn coupling(pcb: &PcbDocument, pair: &DiffPair) -> [NetCoupling; 2] {
    coupling_of(pcb, pair, &pair_tracks(pcb, pair))
}

/// [`coupling`], where `tracks` are the Tracks of both of the pair's Nets.
pub(crate) fn coupling_of(
    pcb: &PcbDocument,
    pair: &DiffPair,
    tracks: &[&Track],
) -> [NetCoupling; 2] {
    let areas = gap_areas(pcb);
    [
        (pair.positive, pair.negative),
        (pair.negative, pair.positive),
    ]
    .map(|(net, other)| {
        let mut result = NetCoupling {
            net,
            length: 0.0,
            uncoupled: 0.0,
            uncoupled_tracks: Vec::new(),
        };
        for track in tracks.iter().filter(|t| t.net == Some(net)) {
            let length = track.geometry.length();
            if length == 0.0 {
                continue;
            }
            let mut beside: Vec<(f64, f64)> = facing(pcb, pair, &areas, track, other, tracks)
                .into_iter()
                .flat_map(|(_, stretches)| stretches)
                .collect();
            beside.extend(jogs(pcb, pair, &areas, track, length, &beside));
            let uncoupled = (length - covered(beside)).max(0.0);
            result.length += length;
            if uncoupled > SLACK {
                result.uncoupled += uncoupled;
                result.uncoupled_tracks.push(track.uuid);
            }
        }
        result
    })
}

/// The edge-to-edge gaps, in nm, at which the pair's Tracks are coupled at `place`.
pub fn window(pcb: &PcbDocument, pair: &DiffPair, place: Place<'_>) -> (f64, f64) {
    let Place { layer, areas } = place;
    let gap =
        |field| pair_value_in(pcb, pair, Some(layer), areas, field).and_then(|s| s.value.length());
    let lo = gap(RuleField::GapMin).unwrap_or(Nm::ZERO);
    let hi = gap(RuleField::GapMax)
        .or_else(|| gap(RuleField::GapPreferred).map(|g| g + GAP_TOLERANCE))
        .unwrap_or_else(|| {
            clearance_between_in(
                pcb,
                Some(pair.positive),
                Some(pair.negative),
                Some(layer),
                areas,
            )
            .unwrap_or(Nm::ZERO)
            .max(lo)
                + GAP_TOLERANCE
        });
    (lo.0 as f64 - SLACK, hi.0 as f64 + SLACK)
}

/// A set of Rule Areas and the coupling window in it.
type Seen = (Vec<Uuid>, (f64, f64));

/// The coupling window ([`window`]) of one pair on one Layer wherever it is asked for: at a
/// point, by the Rule Areas the point is in. Each set of areas is worked out once.
pub struct Windows<'a> {
    pcb: &'a PcbDocument,
    pair: &'a DiffPair,
    layer: Uuid,
    areas: std::sync::Arc<Areas>,
    /// What each set of Rule Areas asked for so far gave.
    seen: std::cell::RefCell<Vec<Seen>>,
}

impl<'a> Windows<'a> {
    pub fn new(pcb: &'a PcbDocument, pair: &'a DiffPair, layer: Uuid) -> Windows<'a> {
        Windows {
            pcb,
            pair,
            layer,
            areas: gap_areas(pcb),
            seen: Default::default(),
        }
    }

    /// The window where the two Tracks face each other at `p`.
    pub fn at(&self, p: Point) -> (f64, f64) {
        self.inside(self.areas.at(p))
    }

    fn inside(&self, on: Vec<Uuid>) -> (f64, f64) {
        if let Some((_, found)) = self.seen.borrow().iter().find(|(a, _)| *a == on) {
            return *found;
        }
        let place = Place {
            layer: self.layer,
            areas: &on,
        };
        let found = window(self.pcb, self.pair, place);
        self.seen.borrow_mut().push((on, found));
        found
    }

    /// The widest gap that counts as coupled anywhere on the board: how far to look.
    pub fn widest(&self) -> f64 {
        std::iter::once(Vec::new())
            .chain(self.areas.uuids().map(|a| vec![a]))
            .map(|on| self.inside(on).1)
            .fold(0.0, f64::max)
    }
}

/// The Rule Areas whose records can set a pair's gap or width, and so its pitch.
pub fn gap_areas(pcb: &PcbDocument) -> std::sync::Arc<Areas> {
    Areas::named_by_cached(
        pcb,
        &[
            RuleKind::DiffPair,
            RuleKind::TrackWidth,
            RuleKind::Clearance,
        ],
    )
}

/// The window between `track` and `other` where they face each other: inside the Rule
/// Areas both are in, each judged at its middle.
fn window_between(
    pcb: &PcbDocument,
    pair: &DiffPair,
    areas: &Areas,
    track: &Track,
    other: &Track,
) -> (f64, f64) {
    let shared = common(&areas.at(middle(track)), &areas.at(middle(other)));
    let place = Place {
        layer: track.layer,
        areas: &shared,
    };
    window(pcb, pair, place)
}

/// How near to the edge of a Rule Area that changes the pair's pitch a jog lies, in nm:
/// twice the larger of the pair's pitches inside and outside the area, each its widest
/// width plus the widest gap it counts as coupled.
pub fn jog_zone(pcb: &PcbDocument, pair: &DiffPair, layer: Uuid, area: Uuid) -> f64 {
    let pitch = |areas: &[Uuid]| {
        let width = [pair.positive, pair.negative]
            .into_iter()
            .map(|net| {
                let range = track_width_range_in(pcb, Some(net), Some(layer), areas);
                range.max.unwrap_or(range.preferred).max(range.preferred)
            })
            .max()
            .unwrap_or(Nm::ZERO);
        width.0 as f64 + window(pcb, pair, Place { layer, areas }).1
    };
    2.0 * pitch(&[]).max(pitch(&[area]))
}

/// The uncoupled stretches of a straight `track`, `length` long and coupled over
/// `coupled`, that are an edge jog: each lies wholly within [`jog_zone`] of the edge of a
/// Rule Area where the pair's window or width changes, as distances along it.
fn jogs(
    pcb: &PcbDocument,
    pair: &DiffPair,
    areas: &Areas,
    track: &Track,
    length: f64,
    coupled: &[(f64, f64)],
) -> Vec<(f64, f64)> {
    let TrackGeometry::Line { from, to } = track.geometry else {
        return Vec::new();
    };
    if areas.is_empty() {
        return Vec::new();
    }
    let mut gaps: Vec<(f64, f64)> = Vec::new();
    let mut sorted = coupled.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut at = 0.0;
    for (s, e) in sorted {
        if s > at {
            gaps.push((at, s));
        }
        at = at.max(e);
    }
    if at < length {
        gaps.push((at, length));
    }
    let point = |d: f64| {
        let t = d / length;
        Point::new(
            Nm((from.x.0 as f64 + (to.x.0 - from.x.0) as f64 * t).round() as i64),
            Nm((from.y.0 as f64 + (to.y.0 - from.y.0) as f64 * t).round() as i64),
        )
    };
    let window = |areas: &[Uuid]| {
        let layer = track.layer;
        window(pcb, pair, Place { layer, areas })
    };
    let outside = window(&[]);
    let width_out = track_width_range_in(pcb, track.net, Some(track.layer), &[]);
    gaps.into_iter()
        .filter(|&(s, e)| {
            let (a, b) = (point(s), point(e));
            areas.edges_near(a, b).into_iter().any(|(area, distance)| {
                let changes = window(&[area]) != outside
                    || track_width_range_in(pcb, track.net, Some(track.layer), &[area])
                        != width_out;
                changes && distance <= jog_zone(pcb, pair, track.layer, area)
            })
        })
        .collect()
}

/// The edge-to-edge gap, in nm, between `track` and the nearest Track of the pair's other
/// Net that runs beside it, coupled, on its Layer; `None` where none does.
pub fn gap_beside(pcb: &PcbDocument, pair: &DiffPair, track: &Track) -> Option<f64> {
    let other = pair.other(track.net?);
    facing(
        pcb,
        pair,
        &gap_areas(pcb),
        track,
        other,
        &pair_tracks(pcb, pair),
    )
    .into_iter()
    .map(|(gap, _)| gap)
    .min_by(f64::total_cmp)
}

/// The Tracks of both of the pair's Nets.
fn pair_tracks<'a>(pcb: &'a PcbDocument, pair: &DiffPair) -> Vec<&'a Track> {
    pcb.tracks()
        .filter(|t| t.net == Some(pair.positive) || t.net == Some(pair.negative))
        .collect()
}

/// The Tracks of `other` among `tracks` (the pair's) that `track` is coupled to: each
/// one's gap, and the stretches of `track`, as distances along it, where it runs beside
/// it with none of the pair's Tracks between them.
fn facing(
    pcb: &PcbDocument,
    pair: &DiffPair,
    areas: &Areas,
    track: &Track,
    other: Uuid,
    tracks: &[&Track],
) -> Vec<(f64, Vec<(f64, f64)>)> {
    let near: Vec<(&Track, Beside)> = tracks
        .iter()
        .filter(|u| u.layer == track.layer && u.uuid != track.uuid)
        .filter_map(|u| beside(track, u).map(|b| (*u, b)))
        .collect();
    near.iter()
        .filter(|(u, _)| u.net == Some(other))
        .filter_map(|(u, b)| {
            let (lo, hi) = window_between(pcb, pair, areas, track, u);
            if !(lo..=hi).contains(&b.gap) {
                return None;
            }
            let mut open = vec![b.stretch];
            for (between, c) in &near {
                // Copper of its own Net that touches `track` is part of it.
                let own = between.net == track.net && c.gap < 0.0;
                if !own && b.behind(c) {
                    open = without(&open, c.stretch);
                }
            }
            (!open.is_empty()).then_some((b.gap, open))
        })
        .collect()
}

/// `stretches` less `cut`, dropping what is no longer than rounding.
fn without(stretches: &[(f64, f64)], cut: (f64, f64)) -> Vec<(f64, f64)> {
    stretches
        .iter()
        .flat_map(|&(s, e)| [(s, e.min(cut.0)), (s.max(cut.1), e)])
        .filter(|(s, e)| e - s > SLACK)
        .collect()
}

/// Where a Track runs beside another, parallel or as a concentric arc.
#[derive(Clone, Copy, Debug)]
struct Beside {
    /// The distance between the two centrelines, in nm, signed by the side it is on.
    offset: f64,
    /// The edge-to-edge gap, in nm.
    gap: f64,
    /// The stretch it runs beside, as distances along the first Track.
    stretch: (f64, f64),
}

impl Beside {
    /// Whether `nearer` runs on the same side as this one, nearer to the first Track.
    fn behind(&self, nearer: &Beside) -> bool {
        self.offset * nearer.offset > 0.0 && nearer.offset.abs() < self.offset.abs() - SLACK
    }
}

/// Where `other` runs beside `track`, parallel or as a concentric arc.
fn beside(track: &Track, other: &Track) -> Option<Beside> {
    let half = (track.width.0 + other.width.0) as f64 / 2.0;
    match (track.geometry, other.geometry) {
        (TrackGeometry::Line { from, to }, TrackGeometry::Line { from: c, to: e }) => {
            let (a, b) = (xy(from), xy(to));
            let len = (b.0 - a.0).hypot(b.1 - a.1);
            let d = ((b.0 - a.0) / len, (b.1 - a.1) / len);
            let (c, e) = (xy(c), xy(e));
            let other_len = (e.0 - c.0).hypot(e.1 - c.1);
            if other_len == 0.0 {
                return None;
            }
            let du = ((e.0 - c.0) / other_len, (e.1 - c.1) / other_len);
            if (d.0 * du.1 - d.1 * du.0).abs() > PARALLEL {
                return None;
            }
            let along = |p: (f64, f64)| (p.0 - a.0) * d.0 + (p.1 - a.1) * d.1;
            let across = |p: (f64, f64)| (p.0 - a.0) * -d.1 + (p.1 - a.1) * d.0;
            let offset = (across(c) + across(e)) / 2.0;
            let gap = (across(c).abs() + across(e).abs()) / 2.0 - half;
            let (t1, t2) = (along(c), along(e));
            let (start, end) = (t1.min(t2).max(0.0), t1.max(t2).min(len));
            (end > start).then_some(Beside {
                offset,
                gap,
                stretch: (start, end),
            })
        }
        (
            TrackGeometry::Arc { from, to, sweep },
            TrackGeometry::Arc {
                from: c,
                to: e,
                sweep: other_sweep,
            },
        ) => {
            let (centre, radius, start, span) = arc(from, to, sweep);
            let (other_centre, other_radius, other_start, other_span) = arc(c, e, other_sweep);
            let error = centre_error(radius, span) + centre_error(other_radius, other_span);
            let apart = (centre.0 - other_centre.0).hypot(centre.1 - other_centre.1);
            if apart > (CONCENTRIC + error).min(CONCENTRIC_MAX) {
                return None;
            }
            let offset = other_radius - radius;
            let gap = offset.abs() - half;
            let tau = std::f64::consts::TAU;
            // The two angle ranges may meet across the wrap: try the other one a turn
            // either way and keep the largest overlap.
            [-tau, 0.0, tau]
                .into_iter()
                .filter_map(|shift| {
                    let lo = start.max(other_start + shift);
                    let hi = (start + span).min(other_start + other_span + shift);
                    (hi - lo > SHARED).then_some(((lo - start) * radius, (hi - start) * radius))
                })
                .max_by(|x, y| (x.1 - x.0).total_cmp(&(y.1 - y.0)))
                .map(|stretch| Beside {
                    offset,
                    gap,
                    stretch,
                })
        }
        _ => None,
    }
}

/// How far off an arc's centre can be, in nm, because its ends are whole nanometres and
/// its sweep whole thousandths of a degree. The centre lies half the chord over the
/// tangent of half the sweep from the chord, so it is the less certain the shallower the
/// arc: under a nanometre for a quarter turn, some 20 nm for 5° at a 5 mm radius.
fn centre_error(radius: f64, span: f64) -> f64 {
    let sine = (span / 2.0).sin().abs().max(1e-9);
    let ends = std::f64::consts::FRAC_1_SQRT_2 / sine;
    let sweep = radius * 0.0005_f64.to_radians() / (2.0 * sine);
    ends + sweep
}

fn xy(p: Point) -> (f64, f64) {
    (p.x.0 as f64, p.y.0 as f64)
}

/// An arc's centre, radius, and the angle range it covers counter-clockwise: its start
/// angle and its span, both in radians.
fn arc(from: Point, to: Point, sweep: reda_model::geom::Millideg) -> ((f64, f64), f64, f64, f64) {
    let centre = xy(arc_centre(from, to, sweep));
    let radius = (from.x.0 as f64 - centre.0).hypot(from.y.0 as f64 - centre.1);
    let angle = |p: Point| (p.y.0 as f64 - centre.1).atan2(p.x.0 as f64 - centre.0);
    let span = (sweep.0 as f64 / 1000.0).to_radians();
    let start = if span >= 0.0 { angle(from) } else { angle(to) };
    (centre, radius, start, span.abs())
}

/// The total length the intervals cover, overlaps counted once.
fn covered(mut intervals: Vec<(f64, f64)>) -> f64 {
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut total = 0.0;
    let mut current: Option<(f64, f64)> = None;
    for (start, end) in intervals {
        current = match current {
            Some((s, e)) if start <= e => Some((s, e.max(end))),
            Some((s, e)) => {
                total += e - s;
                Some((start, end))
            }
            None => Some((start, end)),
        };
    }
    total + current.map_or(0.0, |(s, e)| e - s)
}
