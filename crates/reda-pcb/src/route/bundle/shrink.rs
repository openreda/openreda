//! A Bundle's auto-shrink: with
//! `pcb.route.auto_shrink` on, through a tight spot the spacing drops to the rule minimum
//! and the widths to `min`, and both return past it.
//!
//! - **When:** in `push`, `hug_push` and `walkaround` (and the automatic modes, which act
//!   as `push`), where the Bundle at its size doesn't get through (it fell back, stopped
//!   short or was blocked) or goes round, and the Bundle narrowed does get through, and
//!   by a shorter way where the Bundle at its size went round.
//! - **Narrowed,** each Track is at its Net's `min` width (where it has one and it is less)
//!   and each gap the least the clearance allows, whatever the `user` spacing.
//! - **The tight spot** is where the Bundle at its size would break a rule along the
//!   narrowed way. It narrows a little before it and widens again a little past it: a
//!   stretch of its own on each side, as at a Rule Area's edge ([`edges`]), the Lead-ins
//!   taking the change in pitch.

use super::edges::{self, Edge, MAX_EDGES};
use super::propose::{only_placed, propose_at};
use super::*;
use crate::route::ObstacleMode;

/// Whether auto-shrink applies to the click: the setting on and a mode that moves or goes
/// round what is in the way.
fn applies(s: &BundleSettings) -> bool {
    s.auto_shrink
        && matches!(
            s.mode(),
            ObstacleMode::Push | ObstacleMode::HugPush | ObstacleMode::Walkaround
        )
}

/// Each Track's width narrowed, by Track: its Net's `min` where it is less.
fn narrow_widths(pcb: &PcbDocument, r: &BundleRoute) -> Vec<Nm> {
    narrow_widths_in(pcb, r, &r.widths, &r.areas)
}

/// `widths` (by Track) narrowed inside the Rule Areas `on`: each its Net's `min` there
/// where that is less, a pair's two Tracks the pair's own `min`.
pub(super) fn narrow_widths_in(
    pcb: &PcbDocument,
    r: &BundleRoute,
    widths: &[Nm],
    on: &[Uuid],
) -> Vec<Nm> {
    let mut out: Vec<Nm> = r
        .starts
        .iter()
        .zip(widths)
        .map(|(st, &w)| sizing::min_width_in(pcb, st.net, (r.layer, on)).map_or(w, |m| m.min(w)))
        .collect();
    // A pair's two Tracks narrow to the pair's own `min`.
    for p in &r.pairs {
        let Some(pair) = pcb.diff_pair(p.pair) else {
            continue;
        };
        for t in p.tracks {
            let w = widths[t];
            out[t] = sizing::pair_min_width(pcb, pair, (r.layer, on)).map_or(w, |m| m.min(w));
        }
    }
    out
}

/// The offsets, by Track, of the Tracks in `order` at `widths` and each gap `spacing`
/// (or the least the clearance allows), plus the route's slack.
fn offsets_at(
    pcb: &PcbDocument,
    r: &BundleRoute,
    order: &[usize],
    widths: &[Nm],
    spacing: Option<Nm>,
    slack: Nm,
) -> Vec<f64> {
    let gaps: Vec<Nm> = order
        .windows(2)
        .map(|w| {
            r.gap_in(pcb, (w[0], w[1]), spacing, &r.areas) + r.slack_between(w[0], w[1], slack)
        })
        .collect();
    let placed = gather::offsets(order, widths, &gaps);
    let mut out = vec![0.0; r.starts.len()];
    for (&t, o) in order.iter().zip(placed) {
        out[t] = o;
    }
    out
}

/// The length of `path`.
fn length(path: &[Point]) -> f64 {
    path.windows(2).map(|w| start_distance(w[0], w[1])).sum()
}

/// The point `d` along `path`, and the heading of the segment it is on.
fn along(path: &[Point], d: f64) -> (Point, (i64, i64)) {
    let mut left = d;
    for w in path.windows(2) {
        let l = start_distance(w[0], w[1]);
        if l > 0.0 && left <= l {
            let t = left / l;
            let p = Point::new(
                Nm((w[0].x.0 as f64 + (w[1].x.0 - w[0].x.0) as f64 * t).round() as i64),
                Nm((w[0].y.0 as f64 + (w[1].y.0 - w[0].y.0) as f64 * t).round() as i64),
            );
            return (p, delta(w[0], w[1]));
        }
        left -= l;
    }
    let n = path.len();
    (path[n - 1], delta(path[n - 2], path[n - 1]))
}

/// The Bundle at `offsets` (by Track) and `r`'s widths along the centre piece `a`–`b`:
/// whether every Track keeps clear of the board.
fn clear(board: &Board<'_>, order: &[usize], offsets: &[f64], a: Point, b: Point) -> bool {
    if a == b {
        return true;
    }
    let laid = lanes(&[a, b], delta(a, b), order, offsets);
    order
        .iter()
        .all(|&t| laid[t].len() < 2 || board.hits(t, laid[t][0], laid[t][1]).is_empty())
}

/// Where along `path` the Bundle of `r`, at `offsets` and `r`'s widths, first breaks a
/// rule (`first`) or last does (not `first`), to within a few micrometres: `None` where it
/// keeps clear all along.
fn tight(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    (order, offsets): (&[usize], &[f64]),
    path: &[Point],
    first: bool,
) -> Option<f64> {
    with_board(copper, pcb, r, |board| {
        let mut at = 0.0;
        let mut found = None;
        for w in path.windows(2) {
            let l = start_distance(w[0], w[1]);
            if !clear(board, order, offsets, w[0], w[1]) {
                // Halve toward the first (or the last) place it breaks one.
                let (mut lo, mut hi) = (0.0, 1.0);
                while (hi - lo) * l > 5_000.0 {
                    let mid = (lo + hi) / 2.0;
                    let p = Point::new(
                        Nm((w[0].x.0 as f64 + (w[1].x.0 - w[0].x.0) as f64 * mid).round() as i64),
                        Nm((w[0].y.0 as f64 + (w[1].y.0 - w[0].y.0) as f64 * mid).round() as i64),
                    );
                    let ok = if first {
                        clear(board, order, offsets, w[0], p)
                    } else {
                        clear(board, order, offsets, p, w[1])
                    };
                    match (first, ok) {
                        (true, true) | (false, false) => lo = mid,
                        _ => hi = mid,
                    }
                }
                found = Some(at + l * if first { lo } else { hi });
                if first {
                    return found;
                }
            }
            at += l;
        }
        found
    })
}

/// The room a change of pitch takes along the run: twice the largest change, and the
/// widest Track.
fn room(r: &BundleRoute, from: &[f64], to: &[f64]) -> f64 {
    let change = from
        .iter()
        .zip(to)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max);
    let widest = r.widths.iter().map(|w| w.0).max().unwrap_or(0) as f64;
    2.0 * change + 2.0 * widest + r.micro.0 as f64
}

/// Each Track's point across the run at `at`, heading `heading`, at `offsets`.
fn across(at: Point, heading: (i64, i64), offsets: &[f64]) -> Vec<Point> {
    let (hx, hy) = (heading.0 as f64, heading.1 as f64);
    let len = hx.hypot(hy);
    let (ux, uy) = (hx / len, hy / len);
    offsets
        .iter()
        .map(|o| {
            Point::new(
                Nm((at.x.0 as f64 - uy * o).round() as i64),
                Nm((at.y.0 as f64 + ux * o).round() as i64),
            )
        })
        .collect()
}

/// Whether `p` gets through: it places, keeps every rule and stops nowhere short.
fn through(p: &BundleProposed) -> bool {
    p.places() && p.status == Status::Clear && p.blocked.is_empty() && p.fell_back.is_none()
}

/// The click `r` would place toward `cursor`, narrowed through the tight spot `out` (the
/// click at the Bundle's size) doesn't get through or goes round: the run to a little
/// before it at the Bundle's size, ended there as at an edge, past which the route goes on
/// narrowed. `None` where auto-shrink doesn't apply or narrowing doesn't help.
pub(super) fn narrowed(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    s: &BundleSettings,
    (cursor, targets, n): (Point, Option<&[Point]>, usize),
    out: &BundleProposed,
) -> Option<BundleProposed> {
    if !applies(s) || r.shrunk || n >= MAX_EDGES || !out.left_out.is_empty() {
        return None;
    }
    let widths = narrow_widths(pcb, r);
    // Narrowed only where a Track narrows or a gap closes.
    let detour = out.place.len() > 1 && {
        let straight = corner_path(out.place[0], cursor, s.corner(), s.posture);
        length(&out.place) > length(&straight) + 1.0
    };
    if through(out) && !detour {
        return None;
    }
    // The way the Bundle narrowed takes, from where the run ends now (or its starts).
    let (trial_r, now) = if r.placed() {
        let order = r.order.clone();
        let now: Vec<Point> = if r.running() {
            lanes(&r.centre, heading(&r.centre), &order, &r.offsets)
                .iter()
                .map(|lane| *lane.last().expect("a lane"))
                .collect()
        } else {
            r.starts.iter().map(|st| st.at).collect()
        };
        let mut trial_r = r.clone();
        trial_r.cross(&Edge {
            points: now.clone(),
            areas: r.areas.clone(),
            offsets: offsets_at(pcb, r, &order, &widths, None, r.slack),
            widths: widths.clone(),
            shrunk: true,
        });
        (trial_r, Some(now))
    } else {
        let trial_r = BundleRoute {
            widths: widths.clone(),
            shrunk: true,
            ..r.clone()
        };
        (trial_r, None)
    };
    if widths == r.widths && r.spacing.is_none() {
        return None;
    }
    let trial = propose_at(copper, pcb, &trial_r, cursor, targets, s);
    let shorter = length(&trial.place) + 1.0 < length(&out.place);
    if !through(&trial) || (through(out) && !shorter) || trial.place.len() < 2 {
        return None;
    }
    let order = trial.order.clone();
    let full = if r.placed() {
        r.offsets.clone()
    } else {
        offsets_at(pcb, r, &order, &r.widths, r.spacing, trial.slack)
    };
    let narrow = offsets_at(pcb, r, &order, &widths, None, trial.slack);
    let judged = BundleRoute {
        pushed: trial.pushed.clone(),
        ..r.clone()
    };
    let at_tight = tight(copper, pcb, &judged, (&order, &full), &trial.place, true)?;
    let back = at_tight - room(r, &full, &narrow);
    let edge = |points: Vec<Point>| Edge {
        points,
        areas: r.areas.clone(),
        widths: widths.clone(),
        offsets: narrow.clone(),
        shrunk: true,
    };
    if back > 0.0 {
        let (at, heading) = along(&trial.place, back);
        let points = across(at, heading, &full);
        if let Some(cut) = ended(copper, pcb, r, s, (cursor, targets, n), edge(points)) {
            return Some(cut);
        }
    }
    // Narrowed from where the run ends now.
    match now {
        Some(now) => {
            let cut = BundleProposed {
                order: r.order.clone(),
                offsets: r.offsets.clone(),
                end_lead_ins: Some(now.iter().map(|&p| vec![p]).collect()),
                edge: Some(edge(now)),
                pushed: r.pushed.clone(),
                slack: r.slack,
                ..only_placed(r)
            };
            Some(edges::shown_on(cut, &trial))
        }
        // The Bundle narrowed from its starts meets Rule Area edges as any does.
        None => Some(BundleProposed {
            narrow: Some(widths),
            ..edges::cut(copper, pcb, &trial_r, s, (cursor, targets, n), trial)
        }),
    }
}

/// The click narrowed `r` would place toward `cursor`, `out`, widened again a little past
/// its tight spot: the run to there, ended as at an edge, past which the route goes on at
/// the Bundle's size. `None` where `r` isn't narrowed, or the Bundle at its size doesn't
/// fit anywhere past the tight spot.
pub(super) fn widened(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    s: &BundleSettings,
    (cursor, targets, n): (Point, Option<&[Point]>, usize),
    out: &BundleProposed,
) -> Option<BundleProposed> {
    if !r.shrunk || n >= MAX_EDGES || !out.places() || out.place.len() < 2 {
        return None;
    }
    let order = r.order.clone();
    let widths = r.widths_in(pcb, (r.layer, &r.areas));
    let full = offsets_at(pcb, r, &order, &widths, r.spacing, r.slack);
    let judged = BundleRoute {
        widths: widths.clone(),
        pushed: out.pushed.clone(),
        ..r.clone()
    };
    let last = tight(copper, pcb, &judged, (&order, &full), &out.place, false).unwrap_or(0.0);
    let room = room(&judged, &r.offsets, &full);
    let at = last + room;
    if at + room > length(&out.place) {
        return None;
    }
    let (at, heading) = along(&out.place, at);
    let edge = Edge {
        points: across(at, heading, &full),
        areas: r.areas.clone(),
        widths,
        offsets: full,
        shrunk: false,
    };
    ended(copper, pcb, r, s, (cursor, targets, n), edge)
}

/// The click `r` would place ended on `edge`'s points, as at a Rule Area's edge, when it
/// keeps every rule there and the route goes on past it.
fn ended(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    s: &BundleSettings,
    (cursor, targets, n): (Point, Option<&[Point]>, usize),
    edge: Edge,
) -> Option<BundleProposed> {
    let at_edge = BundleRoute {
        edge_caps: (0..r.starts.len())
            .map(|t| (r.starts[t].net, edge.points[t], edge.widths[t]))
            .collect(),
        ..r.clone()
    };
    let mut cut = propose_at(
        copper,
        pcb,
        &at_edge,
        middle(&edge.points),
        Some(&edge.points),
        s,
    );
    // A run that crosses into a Rule Area's other values ends at its edge first.
    if !through(&cut) || cut.end_lead_ins.is_none() || !edges::stays(pcb, r, &cut.order, &cut) {
        return None;
    }
    cut.ends_route = false;
    cut.look_ahead.clear();
    cut.removes = Removal::default();
    cut.note = None;
    cut.edge = Some(edge);
    let mut past = r.clone();
    place(&mut past, &cut);
    let after = edges::within(copper, pcb, &past, (cursor, targets), s, n + 1);
    if !after.places() {
        return None;
    }
    Some(edges::shown_on(cut, &after))
}
