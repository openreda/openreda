//! Tuning Patterns on the board: where one may sit
//! ([`stretch`]), the copper each shape lays ([`accordion`], [`trombone`], [`sawtooth`],
//! along a [`path`]), what it aims at ([`aim`]), putting the straight path back, keeping
//! patterns whole as other edits change the board, reading a placed pattern to change it
//! ([`edit`]), and what `pcb.tuning.list` and the
//! Board navigator list ([`list`]). Where a pattern's copper may touch other copper of its
//! Net without Signal Length cutting across it is [`joins`].
//!
//! - **A pattern owns its segments.** They change only with their pattern: every Command
//!   that moves, reshapes or deletes a Track refuses one of them ([`refuse_segments`]).
//! - **After every edit** ([`settle`]), a pattern whose segments all moved by one offset
//!   moves with them (its outline and path too), and a pattern that lost a segment, or
//!   whose segment changed Net, Layer or shape alone, is dropped: its remaining segments
//!   stay as plain Tracks.

pub(crate) mod accordion;
pub(crate) mod aim;
pub mod edit;
pub(crate) mod joins;
pub mod list;
pub mod pair;
pub(crate) mod path;
pub(crate) mod plan;
pub(crate) mod sawtooth;
pub(crate) mod stretch;
pub mod tool;
pub(crate) mod trombone;

use std::collections::{BTreeMap, BTreeSet};

use reda_command::CommandError;
use reda_model::geom::{Nm, Point, Vertex};
use reda_model::{InDocument, Object, PcbDocument, Track, TrackGeometry, Transaction, Uuid};

/// The least `space` a pattern on `net` may have at `at` on `layer`: the Net's own clearance
/// inside the Rule Areas there.
pub(crate) fn least_space(pcb: &PcbDocument, net: Uuid, layer: Uuid, at: Point) -> Nm {
    let areas = crate::diff_pair::coupling::gap_areas(pcb).at(at);
    crate::rules::net_rules_in(pcb, Some(net), Some(layer), &areas)
        .clearance
        .unwrap_or(Nm::ZERO)
}

/// `rejected` when any of `objects` is a Tuning Pattern's segment: they can't be selected,
/// dragged or deleted one by one.
pub fn refuse_segments(
    pcb: &PcbDocument,
    objects: &[Uuid],
    doing: &str,
) -> Result<(), CommandError> {
    let Some((segment, pattern)) = objects
        .iter()
        .find_map(|o| pcb.pattern_of_track(*o).map(|p| (*o, p.uuid)))
    else {
        return Ok(());
    };
    let mut err = CommandError::rejected(format!(
        "Track {segment} is a segment of Tuning Pattern {pattern}, which owns it: its \
         segments can't {doing} one by one. Change the pattern, or remove it with \
         `pcb.tuning.delete`"
    ));
    err.details = Some(serde_json::json!({"segment": segment, "pattern": pattern}));
    Err(err)
}

/// [`Copper::whole_track`](crate::Copper::whole_track) up to a Tuning Pattern: the Tracks
/// at either end of one are deleted without it.
pub fn whole_track(pcb: &PcbDocument, copper: &crate::Copper, track: Uuid) -> Vec<Uuid> {
    let whole = copper.whole_track(track);
    if pcb.pattern_of_track(track).is_some()
        || !(whole.iter()).any(|t| pcb.pattern_of_track(*t).is_some())
    {
        return whole;
    }
    let plain: Vec<&Track> = (whole.iter())
        .filter(|t| pcb.pattern_of_track(**t).is_none())
        .filter_map(|t| pcb.track(*t))
        .collect();
    let mut out = BTreeSet::from([track]);
    let mut todo: Vec<&Track> = pcb.track(track).into_iter().collect();
    while let Some(t) = todo.pop() {
        let (a, b) = t.geometry.ends();
        for next in &plain {
            let (p, q) = next.geometry.ends();
            if [a, b].iter().any(|e| *e == p || *e == q) && out.insert(next.uuid) {
                todo.push(next);
            }
        }
    }
    out.into_iter().collect()
}

/// The offset that carries `before` onto `after`, when `after` is `before` moved.
fn offset(before: &TrackGeometry, after: &TrackGeometry) -> Option<Point> {
    let shifted = |g: &TrackGeometry, by: Point| match *g {
        TrackGeometry::Line { from, to } => TrackGeometry::Line {
            from: from + by,
            to: to + by,
        },
        TrackGeometry::Arc { from, to, sweep } => TrackGeometry::Arc {
            from: from + by,
            to: to + by,
            sweep,
        },
    };
    let by = after.ends().0 - before.ends().0;
    (shifted(before, by) == *after).then_some(by)
}

fn shift_geometry(g: &mut TrackGeometry, by: Point) {
    match g {
        TrackGeometry::Line { from, to } | TrackGeometry::Arc { from, to, .. } => {
            *from = *from + by;
            *to = *to + by;
        }
    }
}

/// After an edit: carries each pattern whose segments all moved by one offset along with
/// them, and drops a pattern that lost a segment or whose segments changed otherwise. A
/// pattern the edit itself changed is left as the edit made it.
pub fn settle(tx: &mut Transaction<'_>) -> Result<(), CommandError> {
    let Some(pcb) = tx.project().pcb() else {
        return Ok(());
    };
    if pcb.tuning_patterns().next().is_none() {
        return Ok(());
    }
    let changed: BTreeMap<Uuid, (Option<Track>, Option<Track>)> = tx
        .changes()
        .iter()
        .filter_map(|(uuid, change)| {
            let track = |o: &Option<Object>| match o {
                Some(Object::Track(t)) => Some(t.object.clone()),
                _ => None,
            };
            let (before, after) = (track(&change.before), track(&change.after));
            (before.is_some() || after.is_some()).then_some((*uuid, (before, after)))
        })
        .collect();
    if changed.is_empty() {
        return Ok(());
    }
    let touched_patterns: BTreeSet<Uuid> = tx
        .changes()
        .iter()
        .filter(|(_, c)| {
            matches!(c.before, Some(Object::TuningPattern(_)))
                || matches!(c.after, Some(Object::TuningPattern(_)))
        })
        .map(|(uuid, _)| *uuid)
        .collect();
    let document = pcb.uuid;
    let mut drop = Vec::new();
    let mut moved = Vec::new();
    for pattern in pcb.tuning_patterns() {
        if touched_patterns.contains(&pattern.uuid)
            || !pattern.all_segments().any(|s| changed.contains_key(s))
        {
            continue;
        }
        let mut by: Option<Point> = None;
        let mut whole = true;
        for segment in pattern.all_segments() {
            let Some((before, after)) = changed.get(segment) else {
                whole = false;
                break;
            };
            let (Some(before), Some(after)) = (before, after) else {
                whole = false;
                break;
            };
            let same = before.net == after.net && before.layer == after.layer;
            match offset(&before.geometry, &after.geometry) {
                Some(o) if same && by.is_none_or(|b| b == o) => by = Some(o),
                _ => {
                    whole = false;
                    break;
                }
            }
        }
        match by.filter(|_| whole) {
            Some(by) if by == Point::new(Nm(0), Nm(0)) => {}
            Some(by) => {
                let mut next = pattern.clone();
                for v in &mut next.outline {
                    v.x = v.x + by.x;
                    v.y = v.y + by.y;
                }
                for g in next
                    .path
                    .iter_mut()
                    .chain(next.partner.iter_mut().flat_map(|q| q.path.iter_mut()))
                {
                    shift_geometry(g, by);
                }
                moved.push(next);
            }
            None => drop.push(pattern.uuid),
        }
    }
    for pattern in moved {
        tx.replace(Object::TuningPattern(InDocument::new(document, pattern)))?;
    }
    for pattern in drop {
        tx.remove(pattern)?;
    }
    Ok(())
}

/// The outline of an accordion on the stretch `from` to `to`: a box reaching `reach`
/// either side of it (the left only when `single_side`), and half `width` behind the
/// path on the other side.
pub(crate) fn outline(
    from: Point,
    to: Point,
    reach: f64,
    width: f64,
    single_side: bool,
) -> Vec<Vertex> {
    let frame = accordion::Frame::along(from, to);
    let len = {
        let (dx, dy) = ((to.x.0 - from.x.0) as f64, (to.y.0 - from.y.0) as f64);
        dx.hypot(dy)
    };
    let right = if single_side { -width / 2.0 } else { -reach };
    [
        frame.point(0.0, right),
        frame.point(len, right),
        frame.point(len, reach),
        frame.point(0.0, reach),
    ]
    .into_iter()
    .map(|p| Vertex {
        x: p.x,
        y: p.y,
        sweep: reda_model::geom::Millideg::ZERO,
    })
    .collect()
}

/// Whether two outlines share more than an edge or a point. An accordion's is a box; a
/// trombone's or a sawtooth's follows the route round its corners and bends.
pub(crate) fn outlines_overlap(a: &[Vertex], b: &[Vertex]) -> bool {
    if convex(a) && convex(b) {
        return convex_overlap(a, b);
    }
    use crate::zone::poly;
    let area = |v: &[Vertex]| poly::polygon(poly::contour(v));
    let shared = poly::intersection(&area(a), &area(b));
    // More than a sliver of rounding along a shared edge.
    let ring = |r: &[i_overlay::i_float::int::point::IntPoint<i64>]| {
        let n = r.len();
        let twice: i128 = (0..n)
            .map(|i| {
                let (p, q) = (r[i], r[(i + 1) % n]);
                i128::from(p.x) * i128::from(q.y) - i128::from(q.x) * i128::from(p.y)
            })
            .sum();
        twice.abs() as f64 / 2.0
    };
    let size: f64 = shared
        .iter()
        .map(|shape| {
            let outer = shape.first().map_or(0.0, |c| ring(c));
            outer - shape.iter().skip(1).map(|c| ring(c)).sum::<f64>()
        })
        .sum();
    size > OVERLAP_AREA
}

/// The least shared area that counts as an overlap, nm²: a 30 µm square.
const OVERLAP_AREA: f64 = 1.0e9;

/// Whether an outline is a convex polygon of straight edges.
fn convex(v: &[Vertex]) -> bool {
    if v.len() < 3
        || v.iter()
            .any(|v| v.sweep != reda_model::geom::Millideg::ZERO)
    {
        return false;
    }
    let n = v.len();
    let mut sign = 0.0f64;
    for i in 0..n {
        let (a, b, c) = (v[i], v[(i + 1) % n], v[(i + 2) % n]);
        let cross = ((b.x.0 - a.x.0) as f64) * ((c.y.0 - b.y.0) as f64)
            - ((b.y.0 - a.y.0) as f64) * ((c.x.0 - b.x.0) as f64);
        if cross.abs() < 1.0 {
            continue;
        }
        if sign == 0.0 {
            sign = cross.signum();
        } else if cross.signum() != sign {
            return false;
        }
    }
    true
}

/// Whether two convex outlines share more than an edge or a point.
fn convex_overlap(a: &[Vertex], b: &[Vertex]) -> bool {
    let pts = |v: &[Vertex]| -> Vec<[f64; 2]> {
        v.iter().map(|v| [v.x.0 as f64, v.y.0 as f64]).collect()
    };
    let (a, b) = (pts(a), pts(b));
    if a.len() < 3 || b.len() < 3 {
        return false;
    }
    // Separating axes: an edge normal of either polygon along which their projections do
    // not overlap by more than a nanometre.
    for poly in [&a, &b] {
        for i in 0..poly.len() {
            let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
            let len = (q[0] - p[0]).hypot(q[1] - p[1]);
            if len == 0.0 {
                continue;
            }
            let axis = [-(q[1] - p[1]) / len, (q[0] - p[0]) / len];
            let span = |pts: &[[f64; 2]]| {
                pts.iter()
                    .map(|p| p[0] * axis[0] + p[1] * axis[1])
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), d| {
                        (lo.min(d), hi.max(d))
                    })
            };
            let ((alo, ahi), (blo, bhi)) = (span(&a), span(&b));
            if ahi - blo <= 1.0 || bhi - alo <= 1.0 {
                return false;
            }
        }
    }
    true
}

/// A geometry run the other way.
pub(crate) fn reversed(g: &TrackGeometry) -> TrackGeometry {
    match *g {
        TrackGeometry::Line { from, to } => TrackGeometry::Line { from: to, to: from },
        TrackGeometry::Arc { from, to, sweep } => TrackGeometry::Arc {
            from: to,
            to: from,
            sweep: reda_model::geom::Millideg(-sweep.0),
        },
    }
}
