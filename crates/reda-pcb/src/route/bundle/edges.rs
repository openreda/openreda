//! A Bundle at a Rule Area's edge.
//!
//! Where the run a click places crosses the edge of a Rule Area that changes a Track's
//! width or a gap, the click ends the run at the edge and the route goes on from there at
//! the new side's values, a stretch of its own ([`BundleRoute::left`]):
//!
//! - **The values on each side** follow the route's sizing ([`BundleRoute::sizing`]): the
//!   width mode's value on that side, a width picked up or remembered clipped into the
//!   side's range, and each gap the least that side's `clearance` allows between its two
//!   Nets, or the `user` spacing where that is more. The spacing minimum follows the area.
//! - **Every Track breaks at the edge,** each where it crosses it: the run ends with end
//!   Lead-ins onto the Tracks' points on the edge, as it ends onto a row of targets, and
//!   the next stretch leads in from those points at the new values.
//! - **The points on the edge lie at the larger side's pitch,** each gap and width the
//!   larger of the two sides', so the Bundle narrows just inside the tighter side: going
//!   in, the Lead-ins from the edge points close the gaps past the edge; coming out, the
//!   end Lead-ins open them before it.
//! - **Narrowed through a tight spot** ([`shrink`]), the Bundle's narrowed values count
//!   too: where only they change (an area whose larger clearance is still under the
//!   spacing), the run ends at the edge and goes on narrowed at the new side's; where the
//!   full values change, it goes back to them past the edge.
//! - **No Track crosses into other values uncut.** Where the run can't end at the edge, or
//!   the route can't go on past it, the run stops short of the edge, and places nothing
//!   where no shorter run fits.

use std::sync::Arc;

use super::propose::{only_placed, propose_at};
use super::shrink;
use super::*;
use crate::rules::place::Areas;

/// The most edges one click goes on past.
pub const MAX_EDGES: usize = 8;

/// How many steps back [`short`] tries.
const SHORT_TRIES: usize = 6;

/// The Rule Areas whose records can change a Bundle's widths or gaps.
pub(super) fn areas(pcb: &PcbDocument) -> Arc<Areas> {
    crate::diff_pair::coupling::gap_areas(pcb)
}

/// Where a click ends its stretch at a Rule Area's edge, and the next stretch's values.
#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    /// Each Track's point on the edge, by Track: where its stretch ends and the next one's
    /// Lead-in starts.
    pub points: Vec<Point>,
    /// The Rule Areas past the edge.
    pub areas: Vec<Uuid>,
    /// Each Track's width past the edge.
    pub widths: Vec<Nm>,
    /// Each Track's offset past the edge.
    pub offsets: Vec<f64>,
    /// Past the edge the Bundle is narrowed through a tight spot ([`super::shrink`]).
    pub shrunk: bool,
}

/// The widths (by Track) and the gaps (between neighbours in `order`) of `r` inside the
/// Rule Areas `on`; where `r` is narrowed through a tight spot, its narrowed values there
/// too.
fn values(pcb: &PcbDocument, r: &BundleRoute, order: &[usize], on: &[Uuid]) -> Values {
    let widths = r.widths_in(pcb, (r.layer, on));
    let gaps_at = |spacing: Option<Nm>| -> Vec<Nm> {
        order
            .windows(2)
            .map(|w| r.gap_in(pcb, (w[0], w[1]), spacing, on))
            .collect()
    };
    // Narrowed, each Track at its Net's `min` where that is less and each gap the least
    // that side's clearance allows (`shrink`): those change at an edge as well.
    let narrowed = r.shrunk.then(|| {
        Box::new(Values {
            widths: shrink::narrow_widths_in(pcb, r, &widths, on),
            gaps: gaps_at(None),
            narrowed: None,
        })
    });
    Values {
        widths,
        gaps: gaps_at(r.spacing),
        narrowed,
    }
}

/// A Bundle's widths and gaps on one side of an edge, and narrowed through a tight spot
/// its narrowed widths and gaps.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Values {
    widths: Vec<Nm>,
    gaps: Vec<Nm>,
    narrowed: Option<Box<Values>>,
}

/// `out`, the click `r` would place toward `cursor` (onto `targets`), ended at the first
/// Rule Area edge its run crosses where a width or a gap changes; `out` as it is where its
/// Tracks cross none; else (no run ends at the edge, or none goes on past it) stopped
/// short of the edge. `edges` counts the edges this click went past already.
pub(super) fn cut(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    s: &BundleSettings,
    (cursor, targets, edges): (Point, Option<&[Point]>, usize),
    out: BundleProposed,
) -> BundleProposed {
    if out.edge.is_some() {
        return out;
    }
    let at = (cursor, targets, edges);
    if let Some(narrowed) = shrink::narrowed(copper, pcb, r, s, at, &out) {
        return narrowed;
    }
    if !out.places() || out.place.len() < 2 {
        return out;
    }
    let areas = areas(pcb);
    if areas.is_empty() {
        return shrink::widened(copper, pcb, r, s, at, &out).unwrap_or(out);
    }
    let order = out.order.clone();
    let now = values(pcb, r, &order, &r.areas);
    let fits = |p: &BundleProposed| stays(pcb, r, &order, p);
    let parts = areas.split_path(&out.place);
    let found = parts
        .iter()
        .enumerate()
        .skip(1)
        .map(|(j, part)| (j, values(pcb, r, &order, &part.areas)))
        .find(|(_, next)| *next != now)
        .filter(|_| edges < MAX_EDGES && out.left_out.is_empty());
    let Some((j, next)) = found else {
        if let Some(widened) = shrink::widened(copper, pcb, r, s, at, &out) {
            return widened;
        }
        return if fits(&out) {
            out
        } else {
            short(copper, pcb, r, s, out, &fits)
        };
    };
    let at = parts[j].points[0];
    let heading = delta(at, parts[j].points[1]);
    if heading == (0, 0) {
        return short(copper, pcb, r, s, out, &fits);
    }
    // A narrowed stretch goes back to full values past an edge where they change; where
    // only the narrowed values change (an area's larger clearance), it goes on narrowed at
    // the new side's.
    let side = next;
    let stays_narrowed = now.widths == side.widths && now.gaps == side.gaps;
    let (before, next) = match (&now.narrowed, &side.narrowed) {
        (Some(a), Some(b)) if stays_narrowed => ((**a).clone(), (**b).clone()),
        _ => (now.clone(), side.clone()),
    };
    let shrunk = stays_narrowed && r.shrunk;
    // Every Track reaches the edge at the larger side's widths and gaps.
    let count = r.starts.len();
    let wide = |a: &[Nm], b: &[Nm], extra: Nm| -> Vec<Nm> {
        a.iter().zip(b).map(|(x, y)| *x.max(y) + extra).collect()
    };
    // Each gap's slack, by place: none between an exact pair's two Tracks.
    let slacked = |gaps: &[Nm]| -> Vec<Nm> {
        (gaps.iter().zip(order.windows(2)))
            .map(|(g, w)| *g + r.slack_between(w[0], w[1], r.slack))
            .collect()
    };
    let by_track = |placed: Vec<f64>| {
        let mut offsets = vec![0.0; count];
        for (&t, o) in order.iter().zip(placed) {
            offsets[t] = o;
        }
        offsets
    };
    let pitch = by_track(gather::offsets(
        &order,
        &wide(&before.widths, &next.widths, Nm::ZERO),
        &slacked(&wide(&before.gaps, &next.gaps, Nm::ZERO)),
    ));
    let beyond = |on: &[Uuid]| values(pcb, r, &order, on) == side;
    let points: Option<Vec<Point>> = (0..count)
        .map(|t| crossing(&areas, at, heading, pitch[t], &beyond))
        .collect();
    let Some(points) = points else {
        return short(copper, pcb, r, s, out, &fits);
    };
    // The end Lead-ins keep clear of where each Track goes on at its new width: one
    // that opens out to a wider neighbour comes nearer its end than the pitch.
    let at_edge = BundleRoute {
        edge_caps: (0..count)
            .map(|t| (r.starts[t].net, points[t], next.widths[t]))
            .collect(),
        ..r.clone()
    };
    let mut cut = propose_at(copper, pcb, &at_edge, middle(&points), Some(&points), s);
    if !cut.places() || cut.end_lead_ins.is_none() || !cut.blocked.is_empty() || !fits(&cut) {
        return short(copper, pcb, r, s, out, &fits);
    }
    let gaps: Vec<Nm> = slacked(&next.gaps);
    cut.ends_route = false;
    cut.look_ahead.clear();
    cut.removes = Removal::default();
    cut.note = None;
    cut.edge = Some(Edge {
        points,
        areas: parts[j].areas.clone(),
        offsets: by_track(gather::offsets(&order, &next.widths, &gaps)),
        widths: next.widths,
        shrunk,
    });
    // The route goes on past the edge, or it would end on bare Lead-ins there: the next
    // proposal, its own edges cut, places something.
    let mut past = r.clone();
    place(&mut past, &cut);
    let after = within(copper, pcb, &past, (cursor, targets), s, edges + 1);
    if !after.places() {
        return short(copper, pcb, r, s, out, &fits);
    }
    shown_on(cut, &after)
}

/// Whether each Track of `p`, a click `r` would place, stays where the Bundle's values are
/// the route's.
pub(super) fn stays(
    pcb: &PcbDocument,
    r: &BundleRoute,
    order: &[usize],
    p: &BundleProposed,
) -> bool {
    let areas = areas(pcb);
    let now = values(pcb, r, order, &r.areas);
    p.tracks.iter().all(|t| {
        let mut track: Vec<Point> = t.placed.last().copied().into_iter().collect();
        track.extend(&t.place);
        track.len() < 2
            || (areas.split_path(&track).iter())
                .all(|part| values(pcb, r, order, &part.areas) == now)
    })
}

/// `cut`, a click ended at an edge, shown on to where the click goes past it (`after`):
/// each Track's run past the edge drawn as part of what the click places, and how the
/// rest went.
pub(super) fn shown_on(mut cut: BundleProposed, after: &BundleProposed) -> BundleProposed {
    for (track, next) in cut.tracks.iter_mut().zip(&after.tracks) {
        let mut on = next.placed.clone();
        on.extend(&next.place);
        // `after` draws what is placed and the click's run as placed: what follows them.
        let from = track.placed.len() + track.place.len();
        track
            .place
            .extend(on.iter().skip(from.saturating_sub(1)).skip(1));
        track.look_ahead = next.look_ahead.clone();
    }
    cut.look_ahead = after.look_ahead.clone();
    cut.blocked = after.blocked.clone();
    cut.obstacles = after.obstacles.clone();
    cut.fell_back = cut.fell_back.or(after.fell_back);
    if after.status != Status::Clear {
        cut.status = after.status;
    }
    cut.note = after.note;
    cut
}

/// [`propose_at`] with the run cut at a Rule Area's edge ([`cut`]), `edges` edges on.
pub(super) fn within(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    (cursor, targets): (Point, Option<&[Point]>),
    s: &BundleSettings,
    edges: usize,
) -> BundleProposed {
    let out = propose_at(copper, pcb, r, cursor, targets, s);
    cut(copper, pcb, r, s, (cursor, targets, edges), out)
}

/// `out` stopped short of where a Track of it leaves the route's values: the run to a point
/// back along its centreline, a step at a time, that `fits`, the rest shown as out of
/// reach; or nothing placed where none does.
fn short(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    s: &BundleSettings,
    out: BundleProposed,
    fits: &dyn Fn(&BundleProposed) -> bool,
) -> BundleProposed {
    let path = &out.place;
    let length: f64 = path.windows(2).map(|w| start_distance(w[0], w[1])).sum();
    // A step of the Bundle's width: what its Lead-ins need to turn in.
    let reach = out.offsets.iter().map(|o| o.abs()).fold(0.0f64, f64::max);
    let step = (2.0 * reach).max(r.micro.0 as f64).max(1_000.0);
    let plain = BundleSettings {
        auto_terminate: false,
        lookahead: false,
        ..*s
    };
    for k in 1..=SHORT_TRIES {
        let back = length - step * k as f64;
        if back <= 0.0 {
            break;
        }
        let to = along(path, back);
        let p = propose_at(copper, pcb, r, to, None, &plain);
        if p.places() && p.blocked.is_empty() && p.end_lead_ins.is_none() && fits(&p) {
            let mut blocked = vec![to];
            blocked.extend(path.iter().skip_while(|&&q| q != to).skip(1));
            blocked.push(*path.last().expect("a run"));
            blocked.dedup();
            return BundleProposed {
                blocked,
                status: Status::Clipped,
                ends_route: false,
                note: None,
                ..p
            };
        }
    }
    BundleProposed {
        blocked: out.place.clone(),
        status: Status::Clipped,
        obstacles: out.obstacles,
        ..only_placed(r)
    }
}

/// The point `d` along `path`.
fn along(path: &[Point], d: f64) -> Point {
    let mut left = d;
    for w in path.windows(2) {
        let l = start_distance(w[0], w[1]);
        if left <= l && l > 0.0 {
            let t = left / l;
            return Point::new(
                Nm((w[0].x.0 as f64 + (w[1].x.0 - w[0].x.0) as f64 * t).round() as i64),
                Nm((w[0].y.0 as f64 + (w[1].y.0 - w[0].y.0) as f64 * t).round() as i64),
            );
        }
        left -= l;
    }
    *path.last().expect("a path")
}

/// Where the line `offset` to the left of the centreline's point `at`, along `heading`,
/// crosses into the side `beyond` says: the crossing nearest that line's point beside
/// `at`, to the nanometre nearest the line's exact crossing.
fn crossing(
    areas: &Areas,
    at: Point,
    heading: (i64, i64),
    offset: f64,
    beyond: &dyn Fn(&[Uuid]) -> bool,
) -> Option<Point> {
    let (hx, hy) = (heading.0 as f64, heading.1 as f64);
    let len = hx.hypot(hy);
    let (ux, uy) = (hx / len, hy / len);
    let ideal = [at.x.0 as f64 - uy * offset, at.y.0 as f64 + ux * offset];
    let reach = 4.0 * offset.abs().max(250_000.0);
    let point = |t: f64| {
        Point::new(
            Nm((ideal[0] + ux * t).round() as i64),
            Nm((ideal[1] + uy * t).round() as i64),
        )
    };
    let on = point(0.0);
    let pieces = areas.split_segment(point(-reach), point(reach));
    let found = pieces
        .windows(2)
        .filter(|w| !beyond(&w[0].0) && beyond(&w[1].0))
        .map(|w| w[1].1)
        .min_by_key(|p| {
            let (dx, dy) = ((p.x.0 - on.x.0) as i128, (p.y.0 - on.y.0) as i128);
            dx * dx + dy * dy
        })?;
    let exact = areas
        .crossing_near(ideal, [hx, hy], found)
        .filter(|&q| start_distance(q, found) <= 2.0 && areas.at(q) == areas.at(found));
    Some(exact.unwrap_or(found))
}
