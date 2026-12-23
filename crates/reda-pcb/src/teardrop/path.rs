//! Follow the narrow Track through bends. A taper is a strip of decreasing
//! width along that centreline, with the two turns of each corner joined.
use super::{Junction, base::Base, obstacles::Obstacles, percent};
use crate::copper::shape::BoardShape as _;
use crate::copper::{Copper, Item};
use crate::zone::{ARC_TOLERANCE, fill, poly};
use reda_model::geom::{Nm, Point, grown::Shape};
use reda_model::{PcbDocument, TeardropFill, Track, TrackGeometry, Uuid};
use std::collections::BTreeSet;

fn distance(a: Point, b: Point) -> f64 {
    ((a.x.0 - b.x.0) as f64).hypot((a.y.0 - b.y.0) as f64)
}

pub(super) fn along(a: Point, b: Point, ratio: f64) -> Point {
    Point::new(
        Nm(a.x.0 + ((b.x.0 - a.x.0) as f64 * ratio).round() as i64),
        Nm(a.y.0 + ((b.y.0 - a.y.0) as f64 * ratio).round() as i64),
    )
}

/// A Track's centreline from its end `at` to its other end: a line's two ends, an arc's
/// chords within [`ARC_TOLERANCE`] of it, so a taper follows the curve. `None` when `at`
/// is not an end.
pub(super) fn centreline(track: &Track, at: Point) -> Option<Vec<Point>> {
    let (from, to) = track.geometry.ends();
    let mut points = track.geometry.chords(ARC_TOLERANCE.0 as f64);
    if at == to {
        points.reverse();
    } else if at != from {
        return None;
    }
    Some(points)
}

/// The centreline leaving the target, cut at the requested length, a branch,
/// a new width or a land. A Track whose end lies across the path of another
/// Track forms a junction even if the other Track has no vertex there. An Arc
/// Track is followed along its curve.
pub(super) fn follow(
    pcb: &PcbDocument,
    copper: &Copper,
    first: &Track,
    target: Item,
    start: Point,
    length: Nm,
) -> (Vec<Point>, Vec<Uuid>) {
    let mut path = vec![start];
    let mut used = BTreeSet::new();
    let mut track = first;
    let mut at = start;
    let mut remaining = length.0 as f64;
    'tracks: while remaining > 0.0 && used.insert(track.uuid) {
        let Some(line) = centreline(track, at) else {
            break;
        };
        let end = *line.last().expect("two ends");
        if line.windows(2).all(|w| w[0] == w[1]) {
            break;
        }
        for pair in line.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let d = distance(a, b);
            if d == 0.0 {
                continue;
            }
            let clipped = along(a, b, (remaining / d).min(1.));
            if let Some(stop) = first_junction(pcb, copper, track, target, a, clipped) {
                path.push(stop);
                break 'tracks;
            }
            if remaining <= d {
                path.push(along(a, b, remaining / d));
                break 'tracks;
            }
            path.push(b);
            remaining -= d;
        }
        let others: Vec<_> = copper
            .items_at(track.layer, end)
            .into_iter()
            .filter(|i| {
                if *i == target || *i == (Item::Track { uuid: track.uuid }) || i.is_artwork() {
                    return false;
                }
                if let Item::Track { uuid } = i {
                    let t = pcb.track(*uuid).unwrap();
                    // A nearby round cap can cover this vertex without forming a branch.
                    return t.geometry.runs_through(end);
                }
                true
            })
            .collect();
        let [Item::Track { uuid }] = others[..] else {
            break;
        };
        let next = pcb.track(uuid).unwrap();
        let (a, b) = next.geometry.ends();
        if (a != end && b != end)
            || next.net != first.net
            || next.width != first.width
            || !next.teardrop
        {
            break;
        }
        at = end;
        track = next;
    }
    path.dedup();
    (path, used.into_iter().collect())
}

/// First contact inside a segment with another Track's centreline or a land.
fn first_junction(
    pcb: &PcbDocument,
    copper: &Copper,
    track: &Track,
    target: Item,
    a: Point,
    b: Point,
) -> Option<Point> {
    let line = Shape::chain(&[a, b], 0);
    let length = distance(a, b);
    let mut stop = None;
    let mut first = 1.;
    for (item, shape) in copper.pieces_near(track.layer, &line, Nm::ZERO) {
        if item == target
            || item == (Item::Track { uuid: track.uuid })
            || item.is_artwork()
            || copper.net(item) != track.net
        {
            continue;
        }
        let centre;
        let shape = if let Item::Track { uuid } = item {
            let t = pcb.track(uuid).expect("indexed Track");
            let (from, to) = t.geometry.ends();
            if from == b || to == b {
                continue;
            }
            centre = Shape::track(&t.geometry, Nm::ZERO);
            &centre
        } else {
            shape
        };
        if shape.contains(a) || !shape.touches(&line) {
            continue;
        }
        // Prefix intersection is monotone, including along an oblique Pad edge.
        let mut lo = 0.;
        let mut hi = 1.;
        while (hi - lo) * length > 0.25 {
            let mid = (lo + hi) / 2.;
            if shape.touches(&Shape::chain(&[a, along(a, b, mid)], 0)) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        if hi < first {
            first = hi;
            stop = Some(along(a, b, hi));
        }
    }
    stop
}

/// The base corners come from `base`: each side narrows from its own half-width at
/// the target to half the Track at the tip, and its corner's shift back into the
/// target fades out along the first segment, so a straight side stays straight. Along
/// an Arc Track (`along_arc`), whose path is many short chords, it fades out over the
/// taper's whole length instead, so the sides follow the curve without a kink.
fn taper(
    path: &[Point],
    length: f64,
    width: f64,
    tip: f64,
    curved: bool,
    along_arc: bool,
    base: &Base,
) -> poly::Area {
    if length < 1. || width <= tip {
        return Vec::new();
    }
    let sides = base.sides(width, tip);
    let radius = |s: f64, half: f64| {
        let t = (1.0 - s / length).clamp(0., 1.);
        tip / 2. + (half - tip / 2.) * if curved { t * t } else { t }
    };
    // For a quadratic, the maximum chord error is its second difference
    // divided by four. Both offset edges use this bound in nanometres.
    let flare = 2. * sides[0].half.max(sides[1].half) - tip;
    let steps = if curved {
        (flare / (8. * ARC_TOLERANCE.0 as f64))
            .sqrt()
            .ceil()
            .max(1.)
    } else {
        1.
    };
    let mut strips = Vec::new();
    let mut s = 0.;
    let mut prior: Option<[i_overlay::i_float::int::point::IntPoint<i64>; 2]> = None;
    for pair in path.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let d = distance(a, b);
        let span = d.min(length - s);
        if span <= 0. || d == 0. {
            break;
        }
        let dir = ((b.x.0 - a.x.0) as f64 / d, (b.y.0 - a.y.0) as f64 / d);
        let normal = (-dir.1, dir.0);
        let first = s == 0.;
        let section = |travel: f64| {
            let p = along(a, b, travel / d);
            let fade = if along_arc {
                (1. - (s + travel) / length).max(0.)
            } else if first {
                1. - travel / span
            } else {
                0.
            };
            [(1., sides[0]), (-1., sides[1])].map(|(sign, side)| {
                let r = radius(s + travel, side.half) * sign;
                let back = side.shift * fade;
                poly::ip([
                    p.x.0 + (r * normal.0 + back * dir.0).round() as i64,
                    p.y.0 + (r * normal.1 + back * dir.1).round() as i64,
                ])
            })
        };
        let mut last = section(0.);
        if let Some([l, r]) = prior {
            let c = poly::ip([a.x.0, a.y.0]);
            strips.extend(poly::polygon(vec![l, c, last[0]]));
            strips.extend(poly::polygon(vec![r, c, last[1]]));
        }
        let n = (steps * span / length).ceil().max(1.) as usize;
        for i in 1..=n {
            let next = section(span * i as f64 / n as f64);
            strips.extend(poly::polygon(vec![last[0], last[1], next[1], next[0]]));
            last = next;
        }
        prior = Some(last);
        s += span;
        if s >= length {
            break;
        }
    }
    poly::union(strips)
}

pub(super) fn fit(
    j: &Junction<'_>,
    obstacles: &Obstacles,
    copper: &Copper,
    inputs: String,
) -> TeardropFill {
    let requested = percent(j.size, j.rule.length, j.rule.max_length).0 as f64;
    let length = requested.min(j.path.windows(2).map(|p| distance(p[0], p[1])).sum());
    let width = percent(j.size, j.rule.width, j.rule.max_width).0 as f64;
    let tip = j.track.width.0 as f64;
    let land = copper
        .item_pieces(j.target)
        .into_iter()
        .find(|(layer, _)| *layer == j.track.layer)
        .map(|(_, shape)| shape.clone());
    let base = Base::new(land, &j.path);
    let along_arc = matches!(j.track.geometry, TrackGeometry::Arc { .. });
    let mut area = taper(&j.path, length, width, tip, j.rule.curved, along_arc, &base);
    // A path that simply ends sooner (a junction, a branch, the end of the Track)
    // is complete. Only room taken by clearance counts as shortened.
    let mut shortened = false;
    if !obstacles.clears(&area) {
        let copper_under = std::iter::once(j.target)
            .chain(j.path_tracks.iter().map(|&uuid| Item::Track { uuid }))
            .flat_map(|item| copper.item_pieces(item))
            .filter(|(layer, _)| *layer == j.track.layer)
            .flat_map(|(_, shape)| poly::grown(shape, 0))
            .collect();
        let copper_under = poly::union(copper_under);
        // First move the tip away from the obstruction while reducing the
        // flare. If that leaves only existing copper, try a narrower base
        // at full length before giving up on the junction.
        area.clear();
        for shorten_length in [true, false] {
            let mut lo = 0.;
            let mut hi = 1.;
            while (hi - lo) * length.max(width) > 1. {
                let trial = (lo + hi) / 2.;
                let candidate = taper(
                    &j.path,
                    if shorten_length {
                        length * trial
                    } else {
                        length
                    },
                    tip + (width - tip) * trial,
                    tip,
                    j.rule.curved,
                    along_arc,
                    &base,
                );
                if obstacles.clears(&candidate) {
                    lo = trial;
                    area = candidate;
                } else {
                    hi = trial;
                }
            }
            if !poly::difference(&area, &copper_under).is_empty() {
                break;
            }
            area.clear();
        }
        shortened = !area.is_empty();
    }
    TeardropFill {
        location: j.location,
        inputs,
        shortened,
        shapes: fill::to_shapes(&area),
    }
}
