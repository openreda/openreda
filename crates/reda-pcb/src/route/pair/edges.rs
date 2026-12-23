//! A pair route at a Rule Area's edge.
//!
//! Where the run a click places crosses the edge of a Rule Area that changes the pair's
//! width or gap, the click ends the run at the edge and the route goes on from there at the
//! new side's values, as from a Layer change with no Vias ([`PairVias::is_edge`]):
//!
//! - **The values on each side** follow [`PairRoute::sizing`]: at `preferred` the side's
//!   preferred, a chosen value clipped into the side's range. The side the run is on keeps
//!   the route's values.
//! - **Both Tracks break at the edge,** each where it crosses it: the run ends with end
//!   Lead-ins onto the two points on the edge, as it ends onto a target pair.
//! - **The gap changes by a short symmetric jog just inside the tighter side,** the side of
//!   the smaller pitch: going in, the fresh Lead-ins from the edge points narrow the pitch
//!   past the edge; coming out, the end Lead-ins widen it to the outside pitch before the
//!   edge. Coupling counts the jog as coupled
//!   ([`crate::diff_pair::coupling::jog_zone`]).
//! - Past the edge the Tracks stay on their sides ([`PairRoute::keep`]), and the pair leads
//!   out the way it crossed: where the cursor's corner path turns at the edge, the run goes
//!   a pitch on past the jog and stops (`leads::leaving`).
//! - **No Track crosses into other values uncut.** Where the run can't end at the edge
//!   (a strip too narrow for the jog both ways, say), or one Track crosses an edge its
//!   centreline doesn't, the run stops short of the edge, and places nothing where no
//!   shorter run fits.

use std::sync::Arc;

use super::super::stagger::Chain;
use super::*;
use crate::rules::place::Areas;

/// The most edges one click goes on past.
pub const MAX_EDGES: usize = 8;

/// The most stretches one click places: each edge it goes on past, a split or a tight spot
/// ends one.
pub const MAX_STRETCHES: usize = 64;

/// The Rule Areas whose records can change a pair's width or gap.
pub(in crate::route) fn areas(pcb: &PcbDocument) -> Arc<Areas> {
    crate::diff_pair::coupling::gap_areas(pcb)
}

/// Whether `proposed` ends its run at a Rule Area's edge, the route going on past it.
pub fn is_edge(proposed: &PairProposed) -> bool {
    proposed.vias.as_ref().is_some_and(PairVias::is_edge)
}

/// The width and gap of `r` inside the Rule Areas `on`: what its sizing gives, or narrowed
/// through a tight spot the least there.
fn value(pcb: &PcbDocument, pair: &DiffPair, r: &PairRoute, on: &[Uuid]) -> (Nm, Nm) {
    if r.shrunk
        && let Some(narrow) = super::shrink::narrow(pcb, r, on)
    {
        return narrow;
    }
    sized_in(pcb, pair, r.layer, on, &r.sizing)
}

/// Whether every part of `track` is where `held` says so of its Rule Areas.
fn holds(areas: &Areas, track: &[Point], held: &dyn Fn(&[Uuid]) -> bool) -> bool {
    track.len() < 2 || areas.split_path(track).iter().all(|part| held(&part.areas))
}

/// Whether both `tracks` stay where the pair's values are `r`'s.
pub(super) fn keeps_values(pcb: &PcbDocument, r: &PairRoute, tracks: [&[Point]; 2]) -> bool {
    let areas = areas(pcb);
    let Some(pair) = pcb.diff_pair(r.pair) else {
        return false;
    };
    areas.is_empty()
        || (tracks.iter())
            .all(|t| holds(&areas, t, &|on| value(pcb, pair, r, on) == (r.width, r.gap)))
}

/// `out`, the click `r` would place toward `cursor` (onto `aim`), ended at the first Rule
/// Area edge its run crosses where the pair's width or gap changes; `out` as it is where
/// its Tracks cross none; else (no run ends at the edge, or none goes on past it) stopped
/// short of the edge.
pub(super) fn cut(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    s: &PairSettings,
    (cursor, aim, edges): (Point, Option<[Point; 2]>, usize),
    out: PairProposed,
) -> PairProposed {
    if out.vias.is_some() || out.place.len() < 2 || !out.places() {
        return out;
    }
    let areas = areas(pcb);
    if areas.is_empty() {
        return out;
    }
    let (Some(pair), Some(first)) = (pcb.diff_pair(r.pair), out.first) else {
        return out;
    };
    let value = |on: &[Uuid]| value(pcb, pair, r, on);
    let now = (r.width, r.gap);
    // Each Track of `p` stays where the pair's values are the route's.
    let fits = |p: &PairProposed| {
        p.tracks.iter().all(|t| {
            let mut track = t.placed.last().copied().into_iter().collect::<Vec<_>>();
            track.extend(&t.place);
            // As the Track is laid: a few nanometres of rounding at a joint is taken in.
            holds(&areas, &crate::route::arcs::laid_corners(&track), &|on| {
                value(on) == now
            })
        })
    };
    let parts = areas.split_path(&out.place);
    let found = parts
        .iter()
        .enumerate()
        .skip(1)
        .map(|(j, part)| (j, value(&part.areas)))
        .find(|&(_, next)| next != now);
    let found = found.filter(|_| edges < MAX_EDGES);
    let Some((j, next)) = found else {
        return if fits(&out) {
            out
        } else {
            short(copper, pcb, r, s, out, &fits)
        };
    };
    let (mut at, ahead) = (parts[j].points[0], parts[j].points[1]);
    let mut heading = delta(at, ahead);
    // A corner of the run within a pitch before the edge: the pair crosses the edge on the
    // line before it, rather than jog sideways to aim along the corner's new heading with
    // no room to run along it (the Tracks a few µm off the gap between their two jogs).
    let pitch_now = (now.0 + now.1).0 as f64;
    if let [.., before, corner, _] = parts[j - 1].points[..]
        && distance(corner, at) <= pitch_now
        && delta(before, corner) != (0, 0)
    {
        (at, heading) = (corner, delta(before, corner));
    }
    if heading == (0, 0) {
        return short(copper, pcb, r, s, out, &fits);
    }
    // Both Tracks reach the edge at the larger pitch: the jog is on the tighter side.
    let floor = least_gap(pcb, r.pair, r.layer, &parts[j].areas);
    let ahead = rails::Pitch::of(next.0, next.1, floor);
    let spacing = if r.pitch() < ahead.across {
        ahead
    } else {
        r.spacing()
    };
    let pitch = spacing.across;
    // Each Track breaks where it crosses the edge: no edge ahead of one, no cut.
    let [Some(a), Some(b)] = [first, first.other()].map(|side| {
        let on = rails::rail(&[at], heading, side, first, spacing)[0];
        crossing(&areas, (at, on), heading, pitch, |a| value(a) == next)
    }) else {
        return short(copper, pcb, r, s, out, &fits);
    };
    let targets = [a, b];
    let mut cut = super::propose::aimed(copper, pcb, r, mid(targets), Some(targets), s, false);
    if !cut.places() || cut.end_lead_ins.is_none() || !cut.blocked.is_empty() || !fits(&cut) {
        return short(copper, pcb, r, s, out, &fits);
    }
    cut.ends_route = false;
    cut.look_ahead.clear();
    cut.removes = Removal::default();
    cut.note = None;
    cut.vias = Some(PairVias {
        chains: targets.map(|t| Chain::stack(t, Vec::new())),
        layer: r.layer,
        width: next.0,
        gap: next.1,
        stay: false,
        areas: parts[j].areas.clone(),
        floor,
        line: None,
        shrunk: r.shrunk,
    });
    // The route goes on past the edge, or it would end on two bare Lead-ins there: the
    // next click's proposal, its own edges cut, places something.
    let mut past = r.clone();
    place(&mut past, &cut);
    if !super::propose::within(copper, pcb, &past, (cursor, aim), s, edges + 1).places() {
        return short(copper, pcb, r, s, out, &fits);
    }
    cut
}

/// `out` stopped short of where a Track of it leaves the route's values: the run to a point
/// back along its centreline, a pitch at a time, that `fits` and ends in no poor
/// connection, the rest shown as out of reach; or nothing placed where none does.
fn short(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    s: &PairSettings,
    out: PairProposed,
    fits: &dyn Fn(&PairProposed) -> bool,
) -> PairProposed {
    let path = &out.place;
    let length: f64 = path.windows(2).map(|w| distance(w[0], w[1])).sum();
    let step = r.pitch().0.max(1) as f64;
    for k in 1..=SHORT_TRIES {
        let back = length - step * k as f64;
        if back <= 0.0 {
            break;
        }
        let to = along(path, back);
        let p = super::propose::aimed(copper, pcb, r, to, None, s, false);
        // A run so short past its last corner that a Track's end overlaps its own copper
        // there ends poorly, and the route keeps none of it.
        let poor = || {
            let mut placed = r.clone();
            place(&mut placed, &p);
            super::commit::poor_end(copper, pcb, &placed)
        };
        if p.places() && p.blocked.is_empty() && p.end_lead_ins.is_none() && fits(&p) && !poor() {
            let mut blocked = vec![to];
            blocked.extend(path.iter().skip_while(|&&q| q != to).skip(1));
            blocked.push(*path.last().expect("a run"));
            blocked.dedup();
            return PairProposed {
                blocked,
                status: Status::Clipped,
                ends_route: false,
                note: None,
                ..p
            };
        }
    }
    PairProposed {
        first: None,
        lead_ins: None,
        place: Vec::new(),
        look_ahead: Vec::new(),
        blocked: out.place.clone(),
        end_lead_ins: None,
        status: Status::Clipped,
        ends_route: false,
        removes: Removal::default(),
        note: None,
        tracks: out.tracks.clone().map(|t| PairTrack {
            placed: t.placed,
            ..PairTrack::default()
        }),
        kept: None,
        pushed: r.pushed.clone(),
        ..out
    }
}

/// How many pitches back [`short`] tries.
const SHORT_TRIES: usize = 6;

fn distance(a: Point, b: Point) -> f64 {
    ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64)
}

/// The point `d` along `path`.
fn along(path: &[Point], d: f64) -> Point {
    let mut left = d;
    for w in path.windows(2) {
        let l = distance(w[0], w[1]);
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

/// Where the rail through `on` (half the pitch beside the centreline's point `at`) along
/// `heading` crosses into the side `beyond` says, the crossing nearest `on` within a few
/// pitches, to the nanometre nearest the rail's exact crossing.
pub(in crate::route) fn crossing(
    areas: &Areas,
    (at, on): (Point, Point),
    heading: (i64, i64),
    pitch: Nm,
    beyond: impl Fn(&[Uuid]) -> bool,
) -> Option<Point> {
    let (hx, hy) = (heading.0 as f64, heading.1 as f64);
    let len = hx.hypot(hy);
    let reach = 4.0 * pitch.0.max(1) as f64;
    let point = |t: f64| {
        Point::new(
            Nm((on.x.0 as f64 + hx / len * t).round() as i64),
            Nm((on.y.0 as f64 + hy / len * t).round() as i64),
        )
    };
    let pieces = areas.split_segment(point(-reach), point(reach));
    let found = pieces
        .windows(2)
        .filter(|w| !beyond(&w[0].0) && beyond(&w[1].0))
        .map(|w| w[1].1)
        .min_by_key(|p| {
            let (dx, dy) = ((p.x.0 - on.x.0) as i128, (p.y.0 - on.y.0) as i128);
            dx * dx + dy * dy
        })?;
    // The rail's own line, half the pitch beside the centreline's point `at` unrounded,
    // crosses the edge within a nanometre or two of `found`, which the rounded ends of the
    // segment it was found along put there: the nanometre nearest the exact crossing, on
    // the edge as `found` is, keeps both Tracks' Lead-ins in line with their rails.
    let (vx, vy) = (-hy / len, hx / len);
    let side = (on.x.0 - at.x.0) as f64 * vx + (on.y.0 - at.y.0) as f64 * vy;
    let half = pitch.0 as f64 / 2.0 * side.signum();
    let ideal = [at.x.0 as f64 + vx * half, at.y.0 as f64 + vy * half];
    let exact = areas
        .crossing_near(ideal, [hx, hy], found)
        .filter(|&q| distance(q, found) <= 2.0 && areas.at(q) == areas.at(found));
    Some(exact.unwrap_or(found))
}
