//! Smoothing existing Tracks (`pcb.track.smooth`): the routing smoothing pass
//! at `strong` over Tracks already on the board.
//!
//! - **Lines.** The given Tracks are joined into lines from joint to joint, as a push names
//!   them: two given Tracks of one Net, Layer and width meeting end to end with no other
//!   copper there. A line ends at a Pad, a Via, a T-junction, a width change or a Track
//!   that was not given, and its ends never move. An Arc Track inside a line is one of its
//!   corners: the pass sees the corner where its two tangents meet.
//! - **The pass** is `reda_router::smooth` with what `strong` gives a route's leg: every
//!   corner may move (`from` 0), new segments keep the directions the line has, the Net's
//!   micro-segment length holds, and a centred Pad entry is guarded by
//!   `pcb.route.pad_entry_stability`. Each line has one work budget.
//! - **Rules.** Each new segment keeps the Track Tool's rules against the board, with the
//!   lines smoothed before it in their new places. A line that would gain a poor or
//!   dangling end stays as it was.
//! - **Corner style**: a line
//!   with arc corners is smoothed as its corners, and its arcs are fitted to the new
//!   corners: a corner still where it was keeps its style and radius, and a new corner of
//!   a line that had arcs is an arc of the largest radius the line had, each shrunk to fit
//!   its legs and the rules as the Track Tool fits one. A line none of whose arcs can be
//!   made again stays as it was, so smoothing never turns an arc into a sharp corner. A
//!   line of sharp corners stays sharp.
//! - **A pair**: a given
//!   Track of a pair's Net that runs coupled with an unlocked Track of the other Net takes
//!   that Track along, given or not, and the two lines are smoothed as one body per coupled
//!   stretch, keeping their width and gap. A line coupled with a locked Track, or one with
//!   arc corners or an Arc Track at an end, stays as it is: smoothing it alone would take
//!   the pair apart.
//! - **What stays.** A Tuning Pattern's segments are skipped, and hold what is coupled with
//!   them. Locked Tracks are skipped (and fixed copper to the rest). An Arc
//!   Track at a line's end (on a Pad, at a T-junction) keeps its shape, and the straight
//!   segment tangent to it keeps its place, so it stays tangent. So does an arc of a half
//!   turn or more, whose tangents never meet. A ring of Tracks, or a line that ends on its
//!   own body, stays as it is, as a push leaves it. No other copper moves.

use std::collections::BTreeSet;

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, TrackGeometry, Uuid};
use reda_router::{Angles, Budget, smooth};
use serde_json::{Value, json};

use super::arcs;
use super::coupled::smooth as body;
use super::smoothing::{entry, micro_segment};
use super::tally::Tally;
use super::{Pushed, point, push};
use crate::copper::{Copper, Item};

/// What smoothing the given Tracks does.
#[derive(Debug, Default)]
pub struct TrackSmoothing {
    /// Every Track of each line that changed shape, sorted: each is set, or deleted when
    /// its line has fewer pieces now.
    pub smoothed: Vec<Uuid>,
    /// The given Tracks that are locked and left as they are, sorted.
    pub locked: Vec<Uuid>,
    /// The Commands that write it: `pcb.track.set`, `.add` and `.delete`.
    pub steps: Vec<Value>,
}

/// `tracks` smoothed at `strong` on the board, with `stability` guarding centred Pad
/// entries. Tracks that are not on the board are left out; the caller checks them.
pub fn smooth_tracks(
    copper: &Copper,
    pcb: &PcbDocument,
    tracks: &[Uuid],
    stability: u8,
) -> TrackSmoothing {
    let mut locked = Vec::new();
    let mut given = BTreeSet::new();
    for uuid in tracks {
        let Some(t) = pcb.track(*uuid) else {
            continue;
        };
        if pcb.pattern_of_track(*uuid).is_some() {
            continue;
        }
        if t.locked {
            locked.push(*uuid);
        } else if corner_of(&t.geometry).is_some()
            || matches!(t.geometry, TrackGeometry::Line { .. })
        {
            given.insert(*uuid);
        }
    }
    locked.sort();
    locked.dedup();
    // A pair's coupled partner comes along; one coupled with a locked Track holds.
    let mut held = BTreeSet::new();
    for uuid in given.clone() {
        let t = pcb.track(uuid).expect("a given Track");
        if let Some(partner) = crate::drag::coupled::segment(pcb, copper, t, true) {
            let patterned = pcb.pattern_of_track(partner).is_some();
            if patterned || pcb.track(partner).is_some_and(|p| p.locked) {
                held.insert(uuid);
            } else {
                given.insert(partner);
            }
        }
    }

    // Each line as the pass sees it (its arcs as the corners where their tangents meet),
    // and its corners as they were: each by place, with an arc's radius.
    let mut lines: Vec<Pushed> = Vec::new();
    let mut corners: Vec<Vec<(Point, Option<Nm>)>> = Vec::new();
    let mut fixed: Vec<Vec<Point>> = Vec::new();
    let mut taken = BTreeSet::new();
    for &track in &given {
        if taken.contains(&track) {
            continue;
        }
        let line = line_through(copper, pcb, &given, track, false);
        taken.extend(line.tracks.iter().copied());
        let line = trimmed(pcb, line);
        if line.tracks.len() < 2
            || joins_itself(pcb, &line)
            || line.tracks.iter().any(|t| held.contains(t))
        {
            continue;
        }
        fixed.push(tangents(copper, pcb, &line));
        let (line, found) = as_corners(pcb, line);
        lines.push(line);
        corners.push(found);
    }

    let mut pieces: Vec<Option<Vec<(arcs::Part, TrackGeometry)>>> = vec![None; lines.len()];
    // The pairs' lines first, each pair as one body; a paired line with an arc stays.
    let pairs = body::pairs(pcb, &lines);
    let sharp = |i: usize| fixed[i].is_empty() && corners[i].iter().all(|(_, r)| r.is_none());
    let bodies: Vec<(usize, usize)> = (pairs.iter().copied())
        .filter(|&(i, j)| sharp(i) && sharp(j))
        .collect();
    let mut changed = body::on_board(copper, pcb, &mut lines, &bodies);
    // A line coupled with another Net of its pair, whether smoothed as a body or held,
    // never moves alone.
    let alone: Vec<bool> = (0..lines.len())
        .map(|i| {
            !body::paired(&pairs, i)
                && !lines[i].tracks.iter().any(|&t| {
                    pcb.track(t).is_some_and(|t| {
                        crate::drag::coupled::segment(pcb, copper, t, true).is_some()
                    })
                })
        })
        .collect();
    for i in 0..lines.len() {
        if !alone[i] {
            continue;
        }
        let tally = Tally::default();
        let points = {
            let check = push::line_clear(copper, pcb, &[], &[], &lines, i, &tally);
            let clear = |a, b, budget: &mut Budget| {
                let clear = check(a, b);
                tally.pay(budget).is_ok() && clear
            };
            let line = &lines[i];
            let last = *line.points.last().expect("a line has points");
            let settings = reda_router::Smoothing {
                shorten: true,
                from: 0,
                fixed: fixed[i].clone(),
                angles: Angles::of(&line.points),
                micro: micro_segment(pcb, line.net),
                entries: [
                    entry(copper, pcb, line.layer, line.points[0], stability),
                    entry(copper, pcb, line.layer, last, stability),
                ],
            };
            smooth(&line.points, &settings, &clear, &mut Budget::for_lines(1))
        };
        if points == lines[i].points {
            continue;
        }
        let smoothed = Pushed {
            points,
            ..lines[i].clone()
        };
        let mut now = lines.clone();
        now[i] = smoothed.clone();
        if push::gains_bad_end(copper, &now, i, &[], &tally) {
            continue;
        }
        let rounded = corners[i].iter().any(|(_, r)| r.is_some());
        if rounded {
            let Some(fillets) = refit(copper, pcb, &lines, i, &smoothed, &corners[i], &tally)
            else {
                continue;
            };
            pieces[i] = Some(arcs::pieces(&smoothed.points, &fillets));
        }
        lines[i] = smoothed;
        changed[i] = true;
    }

    let mut out = TrackSmoothing {
        locked,
        ..TrackSmoothing::default()
    };
    for (i, line) in lines.iter().enumerate().filter(|(i, _)| changed[*i]) {
        out.smoothed.extend(line.tracks.iter().copied());
        match &pieces[i] {
            Some(pieces) => out.steps.extend(commit_rounded(pcb, line, pieces)),
            None => out.steps.extend(push::commit_line(line)),
        }
    }
    out.smoothed.sort();
    out
}

/// What corner an Arc Track makes: its radius, when its tangents meet (less than a half
/// turn); `None` for a straight Track.
fn corner_of(geometry: &TrackGeometry) -> Option<Nm> {
    let core = geometry.arc()?;
    (core.sweep.abs() < std::f64::consts::PI - 1e-9).then(|| Nm(core.radius.round() as i64))
}

/// `line` without the Arc Tracks at its ends, which have a leg on one side only.
fn trimmed(pcb: &PcbDocument, mut line: Pushed) -> Pushed {
    let arc = |t: &Uuid| pcb.track(*t).is_some_and(|t| t.geometry.arc().is_some());
    while line.tracks.first().is_some_and(arc) {
        line.tracks.remove(0);
        line.points.remove(0);
    }
    while line.tracks.last().is_some_and(arc) {
        line.tracks.pop();
        line.points.pop();
    }
    line
}

/// `line` as the pass sees it: each Arc Track replaced by the corner where its tangents
/// meet, and every corner of it by place, with an arc's radius.
fn as_corners(pcb: &PcbDocument, line: Pushed) -> (Pushed, Vec<(Point, Option<Nm>)>) {
    let arc = |k: usize| pcb.track(line.tracks[k]).and_then(|t| t.geometry.arc());
    let m = line.tracks.len();
    let mut points = vec![line.points[0]];
    let mut corners = Vec::new();
    for k in 0..m {
        match arc(k) {
            Some(core) => {
                // The corner lies on the bisector, R / cos(θ/2) from the centre.
                let half = (core.sweep.abs() / 2.0).cos();
                let mid = core.at(0.5);
                let at = Point::new(
                    Nm((core.centre[0] + (mid[0] - core.centre[0]) / half).round() as i64),
                    Nm((core.centre[1] + (mid[1] - core.centre[1]) / half).round() as i64),
                );
                points.push(at);
                corners.push((at, Some(Nm(core.radius.round() as i64))));
            }
            None => {
                let end = line.points[k + 1];
                if k + 1 < m && arc(k + 1).is_some() {
                    continue;
                }
                if k + 1 < m {
                    corners.push((end, None));
                }
                points.push(end);
            }
        }
    }
    (Pushed { points, ..line }, corners)
}

/// The arcs of smoothed line `i` (`smoothed`), fitted to its new corners in the style of
/// `corners`, as they were: `None` when an arc corner can't be made again.
fn refit(
    copper: &Copper,
    pcb: &PcbDocument,
    lines: &[Pushed],
    i: usize,
    smoothed: &Pushed,
    corners: &[(Point, Option<Nm>)],
    tally: &Tally,
) -> Option<Vec<arcs::Fillet>> {
    let largest = corners.iter().filter_map(|(_, r)| *r).max()?;
    let points = &smoothed.points;
    let n = points.len();
    let want = |j: usize| -> Option<arcs::Want> {
        if j == 0 || j + 1 == n {
            return None;
        }
        let radius = match corners.iter().find(|(at, _)| *at == points[j]) {
            Some((_, r)) => (*r)?,
            None => largest,
        };
        Some(arcs::Want {
            radius,
            floor: Nm(smoothed.width.0 / 2),
        })
    };
    let check = push::geometry_clear(copper, pcb, lines, i, &[], tally);
    let micro = micro_segment(pcb, smoothed.net);
    let fillets = arcs::fit(points, &want, micro, &mut |_, arc| check(arc));
    let all = (1..n.saturating_sub(1))
        .filter(|&j| {
            want(j).is_some() && arcs::turn(points[j - 1], points[j], points[j + 1]).is_some()
        })
        .all(|j| fillets.iter().any(|f| f.vertex == j));
    all.then_some(fillets)
}

/// The Commands that write a smoothed line with arc corners as `pieces`: its first and
/// last Tracks keep their UUIDs on its first and last straight pieces, the pieces between
/// are added, and its other Tracks go.
fn commit_rounded(
    pcb: &PcbDocument,
    line: &Pushed,
    pieces: &[(arcs::Part, TrackGeometry)],
) -> Vec<Value> {
    let mut out = Vec::new();
    let (first, last) = (line.tracks[0], line.tracks[line.tracks.len() - 1]);
    let set = |track: Uuid, g: &TrackGeometry| {
        let (from, to) = g.ends();
        json!({"id": "pcb.track.set", "params": {
            "tracks": [track], "start": point(from), "end": point(to)}})
    };
    let straight = |g: &TrackGeometry| matches!(g, TrackGeometry::Line { .. });
    let mut middle: &[(arcs::Part, TrackGeometry)] = pieces;
    let mut kept = Vec::new();
    if let Some(((_, g), rest)) = middle.split_first()
        && straight(g)
    {
        out.push(set(first, g));
        kept.push(first);
        middle = rest;
    }
    if first != last
        && let Some(((_, g), rest)) = middle.split_last()
        && straight(g)
    {
        out.push(set(last, g));
        kept.push(last);
        middle = rest;
    }
    if !middle.is_empty() {
        let mut points: Vec<Value> = middle
            .iter()
            .map(|(_, g)| {
                let mut p = point(g.ends().0);
                if let TrackGeometry::Arc { sweep, .. } = g {
                    p["sweep"] = json!(sweep.0);
                }
                p
            })
            .collect();
        points.push(point(middle[middle.len() - 1].1.ends().1));
        let width = pcb.track(first).map_or(line.width, |t| t.width);
        out.push(json!({"id": "pcb.track.add", "params": {
            "net": line.net, "layer": line.layer, "points": points, "width": width.0}}));
    }
    let gone: Vec<Uuid> = line
        .tracks
        .iter()
        .copied()
        .filter(|t| !kept.contains(t))
        .collect();
    if !gone.is_empty() {
        out.push(json!({"id": "pcb.track.delete", "params": {"tracks": gone}}));
    }
    out
}

/// The line of `given` Tracks through `track`, followed both ways to its joints; with
/// `any_width`, on through a joint where only the width changes.
pub(super) fn line_through(
    copper: &Copper,
    pcb: &PcbDocument,
    given: &BTreeSet<Uuid>,
    track: Uuid,
    any_width: bool,
) -> Pushed {
    let t = pcb.track(track).expect("a given Track");
    let (from, to) = t.geometry.ends();
    let mut seen = BTreeSet::from([track]);
    let mut follow = |mut at: Point, mut current: Uuid| {
        let mut out = Vec::new();
        while let Some((next, far)) = joined(copper, pcb, given, current, at, any_width) {
            if !seen.insert(next) {
                break;
            }
            out.push((next, far));
            current = next;
            at = far;
        }
        out
    };
    let ahead = follow(to, track);
    let behind = follow(from, track);
    let mut tracks: Vec<Uuid> = behind.iter().rev().map(|(t, _)| *t).collect();
    let mut points: Vec<Point> = behind.iter().rev().map(|(_, p)| *p).collect();
    tracks.push(track);
    points.extend([from, to]);
    for (t, p) in ahead {
        tracks.push(t);
        points.push(p);
    }
    Pushed {
        tracks,
        layer: t.layer,
        net: t.net,
        width: t.width,
        points,
        ..Pushed::default()
    }
}

/// The given Track joined to `track` at `at`, and its far end: the only other copper
/// there is that Track, of the same Net and (but with `any_width`) width, ending at `at`.
fn joined(
    copper: &Copper,
    pcb: &PcbDocument,
    given: &BTreeSet<Uuid>,
    track: Uuid,
    at: Point,
    any_width: bool,
) -> Option<(Uuid, Point)> {
    let t = pcb.track(track)?;
    let others: Vec<Item> = (copper.items_at(t.layer, at).into_iter())
        .filter(|i| {
            *i != Item::Track { uuid: track }
                && !i.is_artwork()
                && !matches!(i, Item::Zone { .. })
                && match i {
                    Item::Track { uuid } => super::board::at_joint(pcb, *uuid, at),
                    _ => true,
                }
        })
        .collect();
    let [Item::Track { uuid: next }] = others[..] else {
        return None;
    };
    if !given.contains(&next) {
        return None;
    }
    let n = pcb.track(next)?;
    let (from, to) = n.geometry.ends();
    if n.net != t.net || (n.width != t.width && !any_width) {
        return None;
    }
    if from == at {
        Some((next, to))
    } else if to == at {
        Some((next, from))
    } else {
        None
    }
}

/// Whether an end of `line` lies on another of its own Tracks: a ring, or a line that
/// turns back to end on its body. Its ends would come off it when the body moves.
pub(super) fn joins_itself(pcb: &PcbDocument, line: &Pushed) -> bool {
    let n = line.points.len();
    let ends = [
        (line.points[0], line.tracks[0]),
        (line.points[n - 1], line.tracks[line.tracks.len() - 1]),
    ];
    let on = |track: Uuid, at: Point| match pcb.track(track) {
        Some(t) if t.geometry.arc().is_some() => t.geometry.runs_through(at),
        _ => super::board::at_joint(pcb, track, at),
    };
    ends.iter()
        .any(|&(at, end)| (line.tracks.iter()).any(|&other| other != end && on(other, at)))
}

/// The points of `line` that stay so an Arc Track at one of its ends stays tangent: the
/// far end of the segment that meets the arc.
fn tangents(copper: &Copper, pcb: &PcbDocument, line: &Pushed) -> Vec<Point> {
    let n = line.points.len();
    let on_arc = |at: Point| {
        copper
            .items_at(line.layer, at)
            .into_iter()
            .any(|i| match i {
                Item::Track { uuid } => pcb.track(uuid).is_some_and(|t| {
                    matches!(t.geometry, TrackGeometry::Arc { .. }) && {
                        let (a, b) = t.geometry.ends();
                        a == at || b == at
                    }
                }),
                _ => false,
            })
    };
    let mut out = Vec::new();
    if on_arc(line.points[0]) {
        out.push(line.points[1]);
    }
    if on_arc(line.points[n - 1]) {
        out.push(line.points[n - 2]);
    }
    out
}
