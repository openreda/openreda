//! Several Tracks dragged at once:
//! parallel segments slid together, and Track ends and vertices moved together.
//!
//! - **A slide of several segments** is the slide of each by the same offset, so each keeps
//!   its offset from the dragged one. A segment of a coupled pair takes its partner along,
//!   as in a slide of its own. Where one is stopped by a neighbour, all stop there.
//! - **Changing the spacing** (`multi-track.md#changing-the-spacing-later`) moves the others
//!   toward or away from the dragged one: each gap between two neighbouring lanes changes
//!   by the same amount, and never closes below the clearance between the two Nets. A pair
//!   is one lane, so its own gap stays.
//! - **Several ends** move by one offset, each as a drag of that end alone would move it.
//!   One on a Footprint Pad stays attached, unless the drag detaches.
//!
//! Each part is planned on its own ([`super::segment`], [`super::end`]). Parts of one Net can
//! share a neighbour, so those are planned one after the other, each on the board as the
//! ones before it leave it; the part furthest along goes first, which makes room.

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, Track, TrackGeometry, Uuid};

use super::translate::{V, cross, dot, normal, point, sub, vec};
use super::{Corner, Dragged, Held, Obstacles, Options, Plan, TrackEnd, coupled, merge, stop};
use crate::copper::{Copper, Item};
use crate::route::{ObstacleMode, Pushed};
use crate::rules::place::{Place, common, middle};

/// Two straight segments count as parallel when the sine of the angle between them is
/// within this: whole nanometres can't hold an odd angle exactly.
const PARALLEL: f64 = 1e-3;
/// How many positions back from the furthest one a slide with changed gaps is tried at.
const TRIES: i32 = 64;
/// How far short of its offset a part may end and count as there, in nm.
const THERE: f64 = 2.0;

/// The segments of `others` that a slide of `track` takes along, and the ones that stay
/// put because they are not straight or not parallel to it.
pub fn parallel(pcb: &PcbDocument, track: Uuid, others: &[Uuid]) -> (Vec<Uuid>, Vec<Uuid>) {
    let line = |uuid: Uuid| -> Option<V> {
        match pcb.track(uuid)?.geometry {
            TrackGeometry::Line { from, to } => Some(sub(vec(to), vec(from))),
            TrackGeometry::Arc { .. } => None,
        }
    };
    let along = line(track);
    let mut seen = vec![track];
    let others: Vec<Uuid> = (others.iter().copied())
        .filter(|&o| {
            let new = pcb.track(o).is_some() && !seen.contains(&o);
            seen.push(o);
            new
        })
        .collect();
    others.into_iter().partition(|&o| {
        let (Some(a), Some(b)) = (along, line(o)) else {
            return false;
        };
        cross(a, b).abs() <= PARALLEL * a.0.hypot(a.1) * b.0.hypot(b.1)
    })
}

/// One segment of a slide, or two of a coupled pair, and how far across the slide its
/// copper reaches: the lanes a changed spacing moves apart or together.
struct Lane {
    /// The segments planned for: one, whose slide takes a partner along by itself.
    tracks: Vec<Uuid>,
    /// All its Tracks, partners included.
    copper: Vec<Uuid>,
    from: f64,
    to: f64,
}

/// The lanes of the slide in order across it, along `n`. Segments in line with each other
/// (or lying over each other) share a lane.
fn lanes(pcb: &PcbDocument, copper: &Copper, tracks: &[Uuid], options: Options, n: V) -> Vec<Lane> {
    let mut out: Vec<Lane> = Vec::new();
    let mut taken: Vec<Uuid> = Vec::new();
    for &uuid in tracks {
        let Some(t) = pcb.track(uuid).filter(|_| !taken.contains(&uuid)) else {
            continue;
        };
        let partner = (options.keep_coupled && !options.detach)
            .then(|| coupled::segment(pcb, copper, t, false))
            .flatten();
        let own: Vec<&Track> = [Some(t), partner.and_then(|p| pcb.track(p))]
            .into_iter()
            .flatten()
            .collect();
        taken.extend(own.iter().map(|t| t.uuid));
        let reach = own.iter().flat_map(|t| {
            let (a, b) = t.geometry.ends();
            let half = t.width.0 as f64 / 2.0;
            [a, b]
                .into_iter()
                .flat_map(move |p| [dot(vec(p), n) - half, dot(vec(p), n) + half])
        });
        let (from, to) = reach.fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
        out.push(Lane {
            tracks: vec![uuid],
            copper: own.iter().map(|t| t.uuid).collect(),
            from,
            to,
        });
    }
    out.sort_by(|a, b| a.from.total_cmp(&b.from));
    let mut merged: Vec<Lane> = Vec::new();
    for lane in out {
        match merged.last_mut().filter(|last| lane.from < last.to) {
            Some(last) => {
                last.tracks.extend(lane.tracks);
                last.copper.extend(lane.copper);
                last.to = last.to.max(lane.to);
            }
            None => merged.push(lane),
        }
    }
    merged
}

/// The largest clearance between a Net of one lane and a Net of the other, on a Layer both
/// are on.
fn clearance_between(pcb: &PcbDocument, a: &Lane, b: &Lane) -> f64 {
    let tracks = |lane: &Lane| -> Vec<Track> {
        (lane.copper.iter())
            .filter_map(|u| pcb.track(*u).cloned())
            .collect()
    };
    let theirs = tracks(b);
    let areas = crate::diff_pair::coupling::gap_areas(pcb);
    (tracks(a).iter())
        .flat_map(|t| theirs.iter().map(move |o| (t, o)))
        .filter(|(t, o)| t.layer == o.layer)
        .map(|(t, o)| {
            // Where the two face each other, each judged at its middle.
            let shared = common(&areas.at(middle(t)), &areas.at(middle(o)));
            let place = Place {
                layer: t.layer,
                areas: &shared,
            };
            crate::rules::clearance_at(pcb, t.net, o.net, place).0 as f64
        })
        .fold(0.0, f64::max)
}

/// How far across the slide each segment moves away from its offset when every gap changes
/// by `gap`: `(segment, distance along n)`, nothing for the dragged one's lane.
fn spread(pcb: &PcbDocument, lanes: &[Lane], track: Uuid, gap: Nm) -> Vec<(Uuid, f64)> {
    let held = (lanes.iter())
        .position(|l| l.copper.contains(&track))
        .unwrap_or(0);
    // How much each gap really changes: a closing one no further than the clearance, and
    // one already under it not at all.
    let change: Vec<f64> = lanes
        .windows(2)
        .map(|pair| {
            let now = pair[1].from - pair[0].to;
            let least = clearance_between(pcb, &pair[0], &pair[1]).min(now);
            (now + gap.0 as f64).max(least) - now
        })
        .collect();
    let mut out = Vec::new();
    for (i, lane) in lanes.iter().enumerate() {
        let by = if i < held {
            -change[i..held].iter().sum::<f64>()
        } else {
            change[held..i].iter().sum::<f64>()
        };
        out.extend(lane.tracks.iter().map(|t| (*t, by)));
    }
    out
}

/// Slides `track` and the segments of `others` parallel to it by `by`, each gap between
/// them changed by `gap` (see the module docs). Refused where the changed gaps can't be
/// had at `by`, because a neighbour runs out; with `gap` zero the slide stops there
/// instead, and the plan's `by` says how far it got.
#[allow(clippy::too_many_arguments, reason = "one drag's whole setting")]
pub fn segments(
    pcb: &PcbDocument,
    copper: &Copper,
    track: Uuid,
    others: &[Uuid],
    by: Point,
    gap: Nm,
    options: Options,
    mut new_id: impl FnMut() -> Uuid,
) -> Result<Plan, String> {
    let dragged = super::find(pcb, track)?;
    let (moving, _) = parallel(pcb, track, others);
    let (a, b) = dragged.geometry.ends();
    let n = normal(a, b);
    let straight = matches!(dragged.geometry, TrackGeometry::Line { .. });
    let mut m = if options.preserve_angle && !options.detach && straight {
        let d = dot(vec(by), n);
        point((n.0 * d, n.1 * d))
    } else {
        by
    };
    let all: Vec<Uuid> = [track].into_iter().chain(moving).collect();
    let lanes = lanes(pcb, copper, &all, options, n);
    let spread = spread(pcb, &lanes, track, gap);
    let one = Options {
        merge_collinear: false,
        ..options
    };
    // Where a part is stopped short, all stop there: worked out again until they agree.
    for _ in 0..4 {
        let mut parts: Vec<(Uuid, Point)> = (spread.iter())
            .map(|&(uuid, d)| (uuid, m + point((n.0 * d, n.1 * d))))
            .collect();
        parts.sort_by(|p, q| {
            let along = |t: Uuid| {
                pcb.track(t)
                    .map_or(0.0, |t| dot(vec(t.geometry.ends().0), n))
            };
            let ahead = along(q.0).total_cmp(&along(p.0));
            if dot(vec(m), n) < 0.0 {
                ahead.reverse()
            } else {
                ahead
            }
        });
        let nets = |uuid: &(Uuid, Point)| slid_nets(pcb, uuid.0);
        let (mut plan, stopped) = together(pcb, copper, &parts, nets, |board, copper, part| {
            let (uuid, offset) = *part;
            if board.track(uuid).is_none() {
                return Ok((
                    Plan {
                        by: offset,
                        ..Plan::default()
                    },
                    offset,
                ));
            }
            let plan = super::segment(board, copper, uuid, offset, one, &mut new_id)?;
            Ok((plan, offset))
        })?;
        let Some(stopped) = stopped else {
            plan.by = m;
            if !options.detach {
                merge::run(pcb, copper, &mut plan, options, None);
            }
            return Ok(plan);
        };
        if gap != Nm::ZERO {
            return Err("a neighbour has no length left for the changed gaps".into());
        }
        m = stopped;
    }
    Err("the segments can't slide together".into())
}

/// The Nets whose copper a slide of `track` may change: its own, and its pair's other.
fn slid_nets(pcb: &PcbDocument, track: Uuid) -> Vec<Option<Uuid>> {
    let net = pcb.track(track).and_then(|t| t.net);
    match net.and_then(|n| pcb.diff_pair_of_net(n)) {
        Some(pair) => vec![Some(pair.positive), Some(pair.negative)],
        None => vec![net],
    }
}

/// Moves the Track ends `grabs` by `by`, each as [`super::end`] moves one (see the module
/// docs). Ends at one place are one vertex and move once.
#[allow(clippy::too_many_arguments, reason = "one drag's whole setting")]
pub fn ends(
    pcb: &PcbDocument,
    copper: &Copper,
    grabs: &[(Uuid, TrackEnd)],
    by: Point,
    corner: Corner,
    options: Options,
    mut new_id: impl FnMut() -> Uuid,
) -> Result<Plan, String> {
    let moving = loose(pcb, copper, grabs, options.detach)?;
    if moving.is_empty() {
        return Err("every one of these ends is on a Footprint Pad and stays attached".into());
    }
    let one = Options {
        merge_collinear: false,
        ..options
    };
    let mut m = by;
    for _ in 0..4 {
        let mut parts: Vec<(Uuid, TrackEnd, Point)> = moving.clone();
        parts.sort_by(|p, q| dot(vec(q.2), vec(m)).total_cmp(&dot(vec(p.2), vec(m))));
        let nets = |part: &(Uuid, TrackEnd, Point)| slid_nets(pcb, part.0);
        let (mut plan, stopped) = together(pcb, copper, &parts, nets, |board, copper, part| {
            let (uuid, _, at) = *part;
            let layer = pcb.track(uuid).expect("checked").layer;
            // The part before may have shortened or removed this Track: any other ending
            // at the same place moves the same vertex.
            let track = (board.track(uuid).into_iter())
                .chain(super::ending_at(board, copper, layer, at))
                .find(|t| {
                    let (a, b) = t.geometry.ends();
                    a == at || b == at
                });
            let Some(track) = track else {
                return Ok((
                    Plan {
                        by: m,
                        ..Plan::default()
                    },
                    m,
                ));
            };
            let end = if track.geometry.ends().0 == at {
                TrackEnd::From
            } else {
                TrackEnd::To
            };
            let uuid = track.uuid;
            let plan = super::end(board, copper, uuid, end, m, corner, one, &mut new_id)?;
            Ok((plan, m))
        })?;
        let Some(stopped) = stopped else {
            plan.by = m;
            if !options.detach {
                merge::run(pcb, copper, &mut plan, options, None);
            }
            return Ok(plan);
        };
        m = stopped;
    }
    Err("the ends can't move together".into())
}

/// The ends of `grabs` that move, each with where it is: those on a Footprint Pad stay
/// unless `detach`, and of several at one place, or on one Via or Free Pad, one moves for
/// all.
fn loose(
    pcb: &PcbDocument,
    copper: &Copper,
    grabs: &[(Uuid, TrackEnd)],
    detach: bool,
) -> Result<Vec<(Uuid, TrackEnd, Point)>, String> {
    let mut out: Vec<(Uuid, TrackEnd, Point)> = Vec::new();
    let mut places: Vec<(Uuid, Point)> = Vec::new();
    let mut objects: Vec<Item> = Vec::new();
    for &(uuid, end) in grabs {
        let t = super::find(pcb, uuid)?;
        let (from, to) = t.geometry.ends();
        let at = if end == TrackEnd::From { from } else { to };
        if out.iter().any(|&(u, e, _)| (u, e) == (uuid, end)) {
            continue;
        }
        if !detach {
            let items = copper.items_at(t.layer, at);
            if items.iter().any(|i| matches!(i, Item::Pad { .. }))
                || places.contains(&(t.layer, at))
            {
                continue;
            }
            let object = (items.iter())
                .find(|i| matches!(i, Item::Via { .. } | Item::FreePad { .. }))
                .copied();
            if object.is_some_and(|o| objects.contains(&o)) {
                continue;
            }
            objects.extend(object);
            places.push((t.layer, at));
        }
        out.push((uuid, end, at));
    }
    Ok(out)
}

/// Plans `parts` one by one and joins their plans. `plan` gives each part's plan on the
/// board it is handed and the offset it was meant to move by. The second result is the
/// least offset a part was stopped at, if one was.
fn together<P>(
    pcb: &PcbDocument,
    copper: &Copper,
    parts: &[P],
    nets_of: impl Fn(&P) -> Vec<Option<Uuid>>,
    mut plan: impl FnMut(&PcbDocument, &Copper, &P) -> Result<(Plan, Point), String>,
) -> Result<(Plan, Option<Point>), String> {
    let mut whole = Plan::default();
    let mut stopped: Option<Point> = None;
    let mut seen: Vec<Option<Uuid>> = Vec::new();
    for part in parts {
        let nets = nets_of(part);
        let (one, meant) = if nets.iter().any(|n| seen.contains(n)) {
            let board = after(pcb, copper, &whole, &nets);
            plan(&board, &Copper::build(&board), part)?
        } else {
            plan(pcb, copper, part)?
        };
        seen.extend(nets);
        let short = sub(vec(one.by), vec(meant));
        if short.0.hypot(short.1) > THERE {
            let nearer = |p: &Point| vec(*p).0.hypot(vec(*p).1);
            if stopped.is_none_or(|s| nearer(&one.by) < nearer(&s)) {
                stopped = Some(one.by);
            }
        }
        absorb(&mut whole, one);
    }
    Ok((whole, stopped))
}

/// The copper of `nets` as `plan` leaves it, with the Footprints: all a drag of theirs
/// reads. A Net's copper comes from the index, not a scan of the board; only copper on no
/// Net is not listed there.
fn after(pcb: &PcbDocument, copper: &Copper, plan: &Plan, nets: &[Option<Uuid>]) -> PcbDocument {
    let gone = plan.touched();
    let mut kept: Vec<Uuid> = (nets.iter().flatten())
        .flat_map(|&net| copper.net_items(net))
        .map(|item| item.object())
        .collect();
    if nets.contains(&None) {
        kept.extend(pcb.tracks().filter(|t| t.net.is_none()).map(|t| t.uuid));
        kept.extend(pcb.vias().filter(|v| v.net.is_none()).map(|v| v.uuid));
        kept.extend((pcb.free_pads().filter(|p| p.net.is_none())).map(|p| p.uuid));
    }
    kept.retain(|uuid| !gone.contains(uuid));
    pcb.subset_with(
        kept,
        plan.modified.iter().chain(&plan.created).cloned(),
        plan.vias.iter().cloned(),
        plan.free_pads.iter().cloned(),
    )
}

/// Adds `next`, planned on the board `plan` leaves, to `plan`.
fn absorb(plan: &mut Plan, next: Plan) {
    for t in next.modified {
        match plan.created.iter_mut().find(|c| c.uuid == t.uuid) {
            Some(c) => *c = t,
            None => plan.modify(t),
        }
    }
    plan.created.extend(next.created);
    for uuid in next.deleted {
        if plan.created.iter().any(|c| c.uuid == uuid) {
            plan.created.retain(|c| c.uuid != uuid);
        } else {
            plan.modified.retain(|t| t.uuid != uuid);
            plan.deleted.push(uuid);
        }
    }
    for via in next.vias {
        plan.vias.retain(|v| v.uuid != via.uuid);
        plan.vias.push(via);
    }
    for pad in next.free_pads {
        plan.free_pads.retain(|p| p.uuid != pad.uuid);
        plan.free_pads.push(pad);
    }
    plan.collapsed.extend(next.collapsed);
}

/// How far apart the gaps are that a spread is checked at in `stop`, and at most how many.
const SPREAD_STEP: Nm = Nm::from_um(50);
const SPREADS: i64 = 32;

/// Where a slide of several segments with its gaps changed by `gap` gets to on its way to
/// `want`, and the change it keeps: as far as the slide alone goes (with `clear`, to the
/// last clear position of the `stop` obstacle mode), or back from there to the furthest
/// place where the changed gaps fit too. Where they fit nowhere, the gaps stay.
pub fn reach(
    pcb: &PcbDocument,
    copper: &Copper,
    want: Point,
    gap: Nm,
    clear: bool,
    plan_for: impl Fn(Point, Nm) -> Result<Plan, String>,
) -> Result<(Point, Nm), String> {
    let furthest = if clear {
        super::last_clear(pcb, copper, want, |b| plan_for(b, Nm::ZERO).ok())
    } else {
        want
    };
    let furthest = plan_for(furthest, Nm::ZERO)?.by;
    if gap == Nm::ZERO {
        return Ok((furthest, gap));
    }
    let before = plan_for(Point::default(), Nm::ZERO)
        .map(|p| stop::hits(pcb, copper, &p))
        .unwrap_or_default();
    let clear_at = |by: Point, gap: Nm| {
        plan_for(by, gap).is_ok_and(|p| !clear || stop::hits(pcb, copper, &p).is_subset(&before))
    };
    // The segments spread to their gaps through every gap between, so none jumps copper.
    let steps = if clear {
        (gap.0.abs() / SPREAD_STEP.0 + 1).min(SPREADS)
    } else {
        1
    };
    let fits = |by: Point| {
        (1..=steps)
            .rev()
            .all(|i| clear_at(by, Nm(gap.0 / steps * i + gap.0 % steps * i / steps)))
    };
    let at = |t: f64| point((vec(furthest).0 * t, vec(furthest).1 * t));
    if fits(furthest) {
        return Ok((furthest, gap));
    }
    let back = (0..TRIES).rev().map(|i| f64::from(i) / f64::from(TRIES));
    let Some(mut lo) = back.into_iter().find(|t| fits(at(*t))) else {
        return Ok((furthest, Nm::ZERO));
    };
    let mut hi = lo + 1.0 / f64::from(TRIES);
    let length = vec(furthest).0.hypot(vec(furthest).1);
    while (hi - lo) * length > 1.0 {
        let mid = (lo + hi) / 2.0;
        if fits(at(mid)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Ok((at(lo), gap))
}

/// [`super::in_mode`] for a slide of several segments whose gaps change by `gap`: the drag
/// as the obstacle mode leaves it, and the change of the gaps it kept (see [`reach`]).
#[allow(clippy::too_many_arguments, reason = "one drag's whole setting")]
pub fn slide_in_mode(
    pcb: &PcbDocument,
    copper: &Copper,
    want: Point,
    gap: Nm,
    obstacles: Obstacles,
    held: Held,
    previous: &[Pushed],
    plan_for: impl Fn(Point, Nm) -> Result<Plan, String>,
) -> Result<(Dragged, Nm), String> {
    let stops = obstacles.mode() == ObstacleMode::Stop;
    let (by, kept) = reach(pcb, copper, want, gap, stops, &plan_for)?;
    if stops {
        let dragged = Dragged {
            plan: plan_for(by, kept)?,
            pushed: Vec::new(),
            fell_back: None,
            steps: 0,
        };
        return Ok((dragged, kept));
    }
    let mut dragged = super::in_mode(pcb, copper, by, obstacles, held, previous, |b| {
        plan_for(b, kept)
    })?;
    if dragged.fell_back.is_none() || kept == Nm::ZERO {
        return Ok((dragged, kept));
    }
    let (by, kept) = reach(pcb, copper, want, gap, true, &plan_for)?;
    dragged.plan = plan_for(by, kept)?;
    Ok((dragged, kept))
}
