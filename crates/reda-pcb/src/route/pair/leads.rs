//! Where the coupled run begins and ends: fresh Lead-ins from the starts, the end Lead-ins
//! onto a target pair, and the run ahead between them.

use super::*;
use crate::route::coupled;

/// How the route's run starts: as placed, or as fresh Lead-ins lead it out.
pub(super) struct Run {
    pub(super) first: Side,
    /// The centreline from the run's current end (or its fresh start) onward.
    pub(super) ahead: Vec<Point>,
    pub(super) lead_ins: Option<[Vec<Point>; 2]>,
    pub(super) end_lead_ins: Option<[Vec<Point>; 2]>,
}

/// Whether a pair of Lead-ins fits: each clear of the board, and apart from the other
/// Net's Lead-in.
pub(super) fn leads_fit(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    paths: &[Vec<Point>; 2],
) -> bool {
    let moved = Moved::of(&r.pushed);
    (0..2).all(|i| path_hits((copper, pcb, &moved), r, i, &paths[i]).is_empty())
        && apart(pcb, r, &paths[0], &paths[1])
}

/// [`rails::lead_ins`] at `r`'s pitch, where none of them need steps a micro-segment or
/// less long: where both starts lie that near their Tracks' lines (two points on a Rule
/// Area's edge a few µm wider or narrower than the pitch), the run may lie beside their
/// midpoint so that one start is on its Track's line and the other's Lead-in steps the
/// whole way, a piece long enough. The symmetric step of half the way each, at the length
/// of a micro-segment or less, is a Track of its own the DRC flags.
fn lead_ins(
    r: &PairRoute,
    starts: [Point; 2],
    heading: (i64, i64),
    corner: CornerMode,
    first: Option<Side>,
) -> Vec<rails::LeadIns> {
    let pitch = r.pitch();
    let found = rails::lead_ins(starts, heading, corner, r.spacing(), first);
    let short_step = |c: &rails::LeadIns| short_step(r, heading, c);
    if !found.iter().any(short_step) {
        return found;
    }
    let (hx, hy) = (heading.0 as f64, heading.1 as f64);
    let len = hx.hypot(hy);
    let v = (-hy / len, hx / len);
    let mid = rails::midpoint(starts);
    let beside = |p: Point| (p.x.0 - mid.x.0) as f64 * v.0 + (p.y.0 - mid.y.0) as f64 * v.1;
    let half = pitch.0 as f64 / 2.0;
    let sides = match first {
        Some(side) => vec![side],
        None => vec![Side::Left, Side::Right],
    };
    let mut all = found.clone();
    for side in sides {
        for (i, own) in [(0, side), (1, side.other())] {
            let on = if own == Side::Left { half } else { -half };
            let across = beside(starts[i]) - on;
            all.extend(rails::lead_ins_across(
                starts,
                heading,
                corner,
                r.spacing(),
                Some(side),
                across,
            ));
        }
    }
    let mut kept: Vec<rails::LeadIns> = all.into_iter().filter(|c| !short_step(c)).collect();
    if kept.is_empty() {
        return found;
    }
    kept.sort_by(|a, b| a.length().total_cmp(&b.length()));
    kept.dedup();
    kept
}

/// The Lead-ins `made` in `corner`'s own shapes, whose two Tracks run beside each other at
/// no pitch but `r`'s.
///
/// In `90`, starts or targets on a Rule Area's edge that lie a little wider or narrower than
/// the pitch need a square step: along the edge itself it is still at the other side's
/// clearance, and one further on leaves the two Tracks beside each other at the old pitch
/// until then. In place of the second, the step is at 45°.
fn held(
    pcb: &PcbDocument,
    r: &PairRoute,
    corner: CornerMode,
    made: impl Fn(CornerMode) -> Vec<rails::LeadIns>,
) -> Vec<rails::LeadIns> {
    let found = made(corner);
    if corner.straight() != CornerMode::Deg90 {
        return found;
    }
    let Some(slack) = centre::jog_slack(pcb, r, corner) else {
        return found;
    };
    let reach = r.pitch().0 as f64 + slack;
    let holds =
        |c: &rails::LeadIns| coupled::off_pitch(&c.paths[0], &c.paths[1], r.pitch(), reach) == 0;
    if found.iter().all(holds) {
        return found;
    }
    let mut kept: Vec<rails::LeadIns> = found.iter().filter(|c| holds(c)).cloned().collect();
    kept.extend(made(CornerMode::Deg45).into_iter().filter(holds));
    if kept.is_empty() { found } else { kept }
}

/// The Lead-ins from the route's starts into a run that leaves in `heading`: past a split
/// or a change of the pair's size, onto the line the centreline was on.
fn from_starts(
    pcb: &PcbDocument,
    r: &PairRoute,
    heading: (i64, i64),
    corner: CornerMode,
) -> Vec<rails::LeadIns> {
    held(pcb, r, corner, |corner| onto_line(r, heading, corner))
}

/// [`from_starts`] in `corner`'s own Lead-in shapes.
fn onto_line(r: &PairRoute, heading: (i64, i64), corner: CornerMode) -> Vec<rails::LeadIns> {
    if let Some(line) = r.line
        && crossed(r, CornerMode::Deg45).is_some_and(|d| same_direction(d, heading))
    {
        let length = (heading.0 as f64).hypot(heading.1 as f64);
        let d = delta(rails::midpoint(r.starts), line);
        let across = (d.1 as f64 * heading.0 as f64 - d.0 as f64 * heading.1 as f64) / length;
        let mut found =
            rails::lead_ins_across(r.starts, heading, corner, r.spacing(), r.keep, across);
        found.retain(|c| !short_step(r, heading, c));
        if !found.is_empty() {
            return found;
        }
    }
    lead_ins(r, r.starts, heading, corner, r.keep)
}

/// Whether a Lead-in of `c` has a piece across `heading` (the run's) as long as `r`'s
/// micro-segment or less: a step aside that short is a Track of its own the DRC flags.
fn short_step(r: &PairRoute, heading: (i64, i64), c: &rails::LeadIns) -> bool {
    let micro = r.micro.0 as f64;
    let (hx, hy) = (heading.0 as f64, heading.1 as f64);
    let len = hx.hypot(hy);
    if micro <= 0.0 || len == 0.0 {
        return false;
    }
    c.paths.iter().any(|p| {
        p.windows(2).any(|w| {
            let d = delta(w[0], w[1]);
            let l = (d.0 as f64).hypot(d.1 as f64);
            let across = (d.0 as f64 * hy - d.1 as f64 * hx).abs() > 1e-9 * l * len;
            across && l > 0.0 && l <= micro
        })
    })
}

/// Picks the shortest of `found` that fits, else the shortest.
pub(super) fn fitting(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    found: Vec<rails::LeadIns>,
) -> Option<rails::LeadIns> {
    let shortest = found.first().cloned();
    found
        .into_iter()
        .find(|c| leads_fit(copper, pcb, r, &c.paths))
        .or(shortest)
}

/// Fresh Lead-ins from the starts, for a run that heads for `aim`, and the run from
/// where they meet towards `aim` leaving in their direction.
pub(super) fn fresh(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    aim: Point,
    s: &PairSettings,
) -> Option<(rails::LeadIns, Vec<Point>, (i64, i64))> {
    let from = mid(r.starts);
    // Past a Rule Area's edge, the way the pair crossed it first; then the direction the
    // cursor's posture leaves in first, else the other posture's: starts in line with one
    // direction lead out the other way.
    let mut headings: Vec<(i64, i64)> = crossed(r, s.corner).into_iter().collect();
    for posture in [s.posture, s.posture.flipped()] {
        let path = corner_path(from, aim, s.corner, posture);
        if let [a, b, ..] = path[..]
            && !headings.contains(&delta(a, b))
        {
            headings.push(delta(a, b));
        }
    }
    // The first direction whose Lead-ins fit, else the first.
    let fits = |d: (i64, i64)| {
        from_starts(pcb, r, d, s.corner)
            .iter()
            .any(|c| leads_fit(copper, pcb, r, &c.paths))
    };
    let mut heading = headings
        .iter()
        .copied()
        .find(|&d| fits(d))
        .or(headings.first().copied())?;
    let mut waiting = None;
    for _ in 0..2 {
        let found = from_starts(pcb, r, heading, s.corner);
        let Some(lead) = fitting(copper, pcb, r, found) else {
            break;
        };
        match leaving(r, lead.centre, aim, s, heading) {
            Some(run) if run.len() > 1 => return Some((lead, run, heading)),
            _ => {
                let p = corner_path(lead.centre, aim, s.corner, s.posture);
                let next = (p.len() > 1).then(|| delta(p[0], p[1]));
                let centre = lead.centre;
                waiting.get_or_insert((lead, vec![centre], heading));
                match next {
                    Some(d) => heading = d,
                    None => break,
                }
            }
        }
    }
    // The cursor is behind where the run would start: the Lead-ins wait there.
    waiting
}

/// The direction the pair crossed the Rule Area's edge it goes on from, square across it:
/// its run's last piece there. `None` where the route goes on from no edge, or in Any
/// Angle.
fn crossed(r: &PairRoute, corner: CornerMode) -> Option<(i64, i64)> {
    // Any Angle Lead-ins go straight onto the run, never on beside each other.
    if corner == CornerMode::Any {
        return None;
    }
    let left = r.left.last().filter(|l| l.is_edge())?;
    let centre = &left.route.centre;
    (centre.windows(2).rev())
        .map(|w| delta(w[0], w[1]))
        .find(|&d| d != (0, 0))
}

/// A fresh run from `from` towards `aim` that leaves in direction `d`: the corner path that
/// does. Past a Rule Area's edge, where the pair leads out the way it crossed and no
/// corner path does (the cursor's corner path turns at the edge, or within the jog), the
/// run goes a pitch on that way, past the jog its fresh Lead-ins make, and stops there to
/// turn as placed copper turns, by no more than the Corner mode turns (45°, or 90° in
/// `90`). Lead-ins from the edge onto a run turned at the edge would run on beside each
/// other off the gap until level with each other, and Lead-ins that step onto it at the
/// edge pass the wider side's Track ends too near.
fn leaving(
    r: &PairRoute,
    from: Point,
    aim: Point,
    s: &PairSettings,
    d: (i64, i64),
) -> Option<Vec<Point>> {
    let direct = path_between(from, aim, (s.corner, s.posture), Some(d), None);
    if direct.as_ref().is_some_and(|p| p.len() > 1) || crossed(r, s.corner) != Some(d) {
        return direct;
    }
    let length = (d.0 as f64).hypot(d.1 as f64);
    let pitch = r.pitch().0 as f64;
    let on = Point::new(
        Nm(from.x.0 + (d.0 as f64 * pitch / length).round() as i64),
        Nm(from.y.0 + (d.1 as f64 * pitch / length).round() as i64),
    );
    // The most a turn off `d` may take: its cosine.
    let least = if s.corner.straight() == CornerMode::Deg90 {
        0.0
    } else {
        std::f64::consts::FRAC_1_SQRT_2 - 1e-6
    };
    let turns = [s.posture, s.posture.flipped()].into_iter().any(|posture| {
        let p = corner_path(on, aim, s.corner, posture);
        let [a, b, ..] = p[..] else {
            return false;
        };
        let e = delta(a, b);
        let dot = (d.0 as f64 * e.0 as f64 + d.1 as f64 * e.1 as f64)
            / (length * (e.0 as f64).hypot(e.1 as f64));
        dot >= least
    });
    turns.then(|| vec![from, on])
}

/// Whether either end Lead-in of `paths` (each from its target to where it joins the
/// run) crosses, runs along or touches its own Net's Track as `r` has laid it, or comes
/// nearer than a Track's width to it before its last piece: a run turning back onto
/// itself, whose copper closes a loop that loop removal would cut into a hairpin. Only
/// where the Lead-in joins the laid Track's very end may they meet.
pub(super) fn over_own(r: &PairRoute, paths: &[Vec<Point>; 2]) -> bool {
    let width = r.width.0 as f64;
    r.laid().iter().zip(paths).any(|((laid, _), path)| {
        let joint = path.last().filter(|&&j| laid.last() == Some(&j));
        let pieces = laid.len().saturating_sub(1);
        (laid.windows(2)).enumerate().any(|(i, a)| {
            (path.windows(2)).any(|b| {
                lie_over(a[0], a[1], b[0], b[1])
                    || (i + 1 < pieces && rails::segment_distance(a[0], a[1], b[0], b[1]) < width)
                    || (touch(a[0], a[1], b[0], b[1])
                        && !joint.is_some_and(|&j| {
                            on_segment(j, a[0], a[1]) && on_segment(j, b[0], b[1])
                        }))
            })
        })
    })
}

/// Whether segments `p`–`q` and `u`–`v` have a point in common, an end included.
fn touch(p: Point, q: Point, u: Point, v: Point) -> bool {
    let cross = |a: Point, b: Point, c: Point| {
        ((b.x.0 - a.x.0) as i128 * (c.y.0 - a.y.0) as i128
            - (b.y.0 - a.y.0) as i128 * (c.x.0 - a.x.0) as i128)
            .signum()
    };
    let (d1, d2) = (cross(p, q, u), cross(p, q, v));
    let (d3, d4) = (cross(u, v, p), cross(u, v, q));
    (d1 * d2 < 0 && d3 * d4 < 0)
        || (d1 == 0 && on_segment(u, p, q))
        || (d2 == 0 && on_segment(v, p, q))
        || (d3 == 0 && on_segment(p, u, v))
        || (d4 == 0 && on_segment(q, u, v))
}

/// Whether `c`, on the line through `a` and `b`, lies between them, the ends included.
fn on_segment(c: Point, a: Point, b: Point) -> bool {
    let within = |c: i64, a: i64, b: i64| a.min(b) <= c && c <= a.max(b);
    let collinear = (b.x.0 - a.x.0) as i128 * (c.y.0 - a.y.0) as i128
        == (b.y.0 - a.y.0) as i128 * (c.x.0 - a.x.0) as i128;
    collinear && within(c.x.0, a.x.0, b.x.0) && within(c.y.0, a.y.0, b.y.0)
}

/// Whether segments `p`–`q` and `u`–`v` cross inside both, or lie along each other for a
/// length.
fn lie_over(p: Point, q: Point, u: Point, v: Point) -> bool {
    let cross = |a: Point, b: Point, c: Point| {
        (b.x.0 - a.x.0) as i128 * (c.y.0 - a.y.0) as i128
            - (b.y.0 - a.y.0) as i128 * (c.x.0 - a.x.0) as i128
    };
    let (d1, d2) = (cross(p, q, u), cross(p, q, v));
    let (d3, d4) = (cross(u, v, p), cross(u, v, q));
    if d1 == 0 && d2 == 0 {
        if p == q {
            return false;
        }
        let along = |c: Point| {
            (q.x.0 - p.x.0) as i128 * (c.x.0 - p.x.0) as i128
                + (q.y.0 - p.y.0) as i128 * (c.y.0 - p.y.0) as i128
        };
        let (lo, hi) = (along(u).min(along(v)), along(u).max(along(v)));
        return lo.max(0) < hi.min(along(q));
    }
    d1.signum() * d2.signum() < 0 && d3.signum() * d4.signum() < 0
}

/// Whether the last leg of `run` is longer than its last corner's mitre reaches along it
/// for the inside Track, by more than a micro-segment. A run of one leg that goes on from
/// the placed centreline turns where it starts, from the centreline's last piece.
fn last_leg_clear(run: &[Point], r: &PairRoute) -> bool {
    let n = run.len();
    let before = match n {
        0 | 1 => return true,
        2 => match r.centre.split_last() {
            Some((&end, rest)) if end == run[0] => rest.iter().rev().find(|&&p| p != end),
            _ => None,
        },
        _ => Some(&run[n - 3]),
    };
    let Some(&before) = before else {
        return true;
    };
    let reach = arcs::turn(before, run[n - 2], run[n - 1]).map_or(0.0, |theta| {
        r.pitch().0 as f64 / 2.0 * (theta.abs() / 2.0).tan()
    });
    start::distance(run[n - 2], run[n - 1]) > reach + r.micro.0 as f64
}

/// The end of a run from `from` (leaving in `leave`, when fresh) onto `targets`: the end
/// Lead-ins and the centreline to where they meet. `None` when no shape fits.
pub(super) fn ending(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    first: Side,
    (from, leave): (Point, Option<(i64, i64)>),
    targets: [Point; 2],
    s: &PairSettings,
) -> Option<(Vec<Point>, [Vec<Point>; 2])> {
    let end = mid(targets);
    // Either posture's last direction, the cursor's posture first: a run that would
    // arrive in line with the targets arrives the other way.
    [s.posture, s.posture.flipped()]
        .into_iter()
        .find_map(|posture| {
            let towards = corner_path(from, end, s.corner, posture);
            let n = towards.len();
            if n < 2 || leave.is_some_and(|d| !same_direction(delta(towards[0], towards[1]), d)) {
                return None;
            }
            let arrive = delta(towards[n - 2], towards[n - 1]);
            // Seen from the targets the run comes the other way, so the sides swap.
            let back = (-arrive.0, -arrive.1);
            let found = held(pcb, r, s.corner, |corner| {
                lead_ins(r, targets, back, corner, Some(first.other()))
            });
            // The shortest Lead-ins that fit and leave the run's last leg room past its
            // last corner's mitre, so the inside Track runs on before it turns into them.
            let (lead, run) = found.into_iter().find_map(|lead| {
                if !leads_fit(copper, pcb, r, &lead.paths) || over_own(r, &lead.paths) {
                    return None;
                }
                let run = path_between(
                    from,
                    lead.centre,
                    (s.corner, s.posture),
                    leave,
                    Some(arrive),
                )?;
                (run.len() >= 2 && last_leg_clear(&run, r)).then_some((lead, run))
            })?;
            let ends = lead.paths.map(|mut p| {
                p.reverse();
                p
            });
            Some((run, ends))
        })
        .or_else(|| jogging(copper, pcb, r, first, (from, leave), targets, s))
}

/// [`ending`] for a run that arrives head on in the direction it goes (`leave`, else its
/// last piece's) but a little off the targets' line, nearer than one bend takes up: it
/// goes on, jogs across and straightens again before the end Lead-ins.
fn jogging(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    first: Side,
    (from, leave): (Point, Option<(i64, i64)>),
    targets: [Point; 2],
    s: &PairSettings,
) -> Option<(Vec<Point>, [Vec<Point>; 2])> {
    let d = leave.or_else(|| {
        r.centre
            .windows(2)
            .rev()
            .map(|w| delta(w[0], w[1]))
            .find(|d| *d != (0, 0))
    })?;
    let back = (-d.0, -d.1);
    let found = held(pcb, r, s.corner, |corner| {
        lead_ins(r, targets, back, corner, Some(first.other()))
    });
    let lead = (found.into_iter())
        .find(|c| leads_fit(copper, pcb, r, &c.paths) && !over_own(r, &c.paths))?;
    // The jog, as long along as it is across, ends a pitch back from where the
    // Lead-ins meet, leaving its corners room; the run goes on straight before it.
    let length = (d.0 as f64).hypot(d.1 as f64);
    let u = (d.0 as f64 / length, d.1 as f64 / length);
    let (dx, dy) = (
        (lead.centre.x.0 - from.x.0) as f64,
        (lead.centre.y.0 - from.y.0) as f64,
    );
    let (along, across) = (dx * u.0 + dy * u.1, (dx * -u.1 + dy * u.0).abs());
    let back = r.pitch().0 as f64;
    if along <= back + across {
        return None;
    }
    let before = Point::new(
        Nm(lead.centre.x.0 - (u.0 * back).round() as i64),
        Nm(lead.centre.y.0 - (u.1 * back).round() as i64),
    );
    let mut run = path_between(from, before, (s.corner, s.posture), Some(d), None)?;
    run.push(lead.centre);
    run.dedup();
    let n = run.len();
    if n < 3 || !same_direction(delta(run[n - 2], run[n - 1]), d) {
        return None;
    }
    let ends = lead.paths.map(|mut p| {
        p.reverse();
        p
    });
    Some((run, ends))
}

/// Fresh Lead-ins of side `first`, met at `from` and leaving in `heading`, met again on
/// the line the run `ahead` arrives at the end Lead-ins along, where that line is beside
/// theirs by no more than the gap's jog slack: a jog that small, the two Tracks stepping
/// aside a pitch apart along it, leaves a coupled stretch off the gap; each Lead-in's
/// spread takes it up instead. `None` where the run arrives another way, the lines are
/// farther apart or no such Lead-ins fit, or where they would step aside by a
/// micro-segment or less: [`lead_ins`] chose one Track's longer step over that.
fn onto_end_line(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    (first, from, heading): (Side, Point, (i64, i64)),
    ahead: &[Point],
    s: &PairSettings,
) -> Option<rails::LeadIns> {
    let slack = centre::jog_slack(pcb, r, s.corner)?;
    let n = ahead.len();
    if n < 2 || !same_direction(delta(ahead[n - 2], ahead[n - 1]), heading) {
        return None;
    }
    let length = (heading.0 as f64).hypot(heading.1 as f64);
    let v = (-heading.1 as f64 / length, heading.0 as f64 / length);
    let starts = mid(r.starts);
    let side = |p: Point| (p.x.0 - starts.x.0) as f64 * v.0 + (p.y.0 - starts.y.0) as f64 * v.1;
    let across = side(ahead[n - 1]);
    let off = across - side(from);
    if off.abs() < 0.5 || off.abs() > slack {
        return None;
    }
    held(pcb, r, s.corner, |corner| {
        let pitch = r.spacing();
        rails::lead_ins_across(r.starts, heading, corner, pitch, Some(first), across)
    })
    .into_iter()
    .find(|c| !short_step(r, heading, c) && leads_fit(copper, pcb, r, &c.paths))
}

/// The run `centre` with its one jog, onto the line of the end Lead-ins, taken out: straight
/// on along its first piece to end Lead-ins of `targets` that meet on that line. `None`
/// where the run is not two pieces along one way with a jog between them within the gap's
/// jog slack, or no such Lead-ins fit.
///
/// Such a jog leaves a coupled stretch off the gap ([`onto_end_line`]). A longer run's
/// piece before the jog moves over ([`centre::unjog`]), but this one starts where the
/// stretch does, narrowed or widened there or on another Layer, and can't: the end
/// Lead-ins' spread takes the jog up instead.
pub(super) fn onto_run_line(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    (first, run): (Side, &[Point]),
    targets: [Point; 2],
    s: &PairSettings,
) -> Option<(Vec<Point>, [Vec<Point>; 2])> {
    let &[from, before, after, end] = run else {
        return None;
    };
    let d = delta(from, before);
    let slack = centre::jog_slack(pcb, r, s.corner)?;
    if !same_direction(delta(after, end), d) {
        return None;
    }
    let length = (d.0 as f64).hypot(d.1 as f64);
    // To the left of the way the end Lead-ins leave the targets.
    let v = (d.1 as f64 / length, -d.0 as f64 / length);
    let middle = mid(targets);
    let side = |p: Point| (p.x.0 - middle.x.0) as f64 * v.0 + (p.y.0 - middle.y.0) as f64 * v.1;
    let across = side(from);
    let off = across - side(end);
    if off.abs() < 0.5 || off.abs() > slack {
        return None;
    }
    let back = (-d.0, -d.1);
    let lead = held(pcb, r, s.corner, |corner| {
        let pitch = r.spacing();
        rails::lead_ins_across(targets, back, corner, pitch, Some(first.other()), across)
    })
    .into_iter()
    .filter(|c| same_direction(delta(before, c.centre), d))
    .find(|c| {
        !short_step(r, back, c) && leads_fit(copper, pcb, r, &c.paths) && !over_own(r, &c.paths)
    })?;
    let ends = lead.paths.map(|mut p| {
        p.reverse();
        p
    });
    Some((vec![from, lead.centre], ends))
}

/// The run ahead of `r`: its side, the centreline ahead from the run's end (or fresh
/// start), and the Lead-ins a click would place.
pub(super) fn run(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    cursor: Point,
    targets: Option<[Point; 2]>,
    s: &PairSettings,
) -> Option<Run> {
    let aim = targets.map_or(cursor, mid);
    let (first, from, leave, lead_ins) = match r.first {
        Some(first) => (first, *r.centre.last()?, None, None),
        None => {
            let (lead, _, heading) = fresh(copper, pcb, r, aim, s)?;
            (lead.first, lead.centre, Some(heading), Some(lead.paths))
        }
    };
    if let Some(targets) = targets
        && let Some((ahead, ends)) = ending(copper, pcb, r, first, (from, leave), targets, s)
    {
        if let Some(d) = leave
            && let Some(lead) = onto_end_line(copper, pcb, r, (first, from, d), &ahead, s)
            && let Some((ahead, ends)) =
                ending(copper, pcb, r, first, (lead.centre, leave), targets, s)
        {
            return Some(Run {
                first,
                ahead,
                lead_ins: Some(lead.paths),
                end_lead_ins: Some(ends),
            });
        }
        return Some(Run {
            first,
            ahead,
            lead_ins,
            end_lead_ins: Some(ends),
        });
    }
    let ahead = match leave {
        // A fresh run leaves in the Lead-ins' direction, or waits at its start.
        Some(d) => leaving(r, from, cursor, s, d)
            .filter(|p| p.len() > 1)
            .unwrap_or_else(|| vec![from]),
        None => corner_path(from, cursor, s.corner, s.posture),
    };
    Some(Run {
        first,
        ahead,
        lead_ins,
        end_lead_ins: None,
    })
}
