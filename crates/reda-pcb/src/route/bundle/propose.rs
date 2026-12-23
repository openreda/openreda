//! [`propose`]: the Multi-Track Tool's next click at the cursor, step by step.
//!
//! 1. [`run`](super::run): where the run goes on from (its end, or fresh Lead-ins), and
//!    onto a row of targets the end Lead-ins.
//! 2. [`body_move`]: the centreline ahead routed as one body in the obstacle mode.
//! 3. [`Centre::of`]: the whole centreline the click would leave, with placed points a
//!    move runs straight on through and near-straight corners taken out.
//! 4. The Lead-ins joined to the Tracks, and new ones checked.
//! 5. [`check_ahead`]: every Track checked along the run, clipped where one breaks a
//!    rule, and the end Lead-ins checked.
//! 6. [`kept_arcs`]: the rounded corners whose arcs keep the rules.
//! 7. [`drawn`]: each Track as the canvas draws it.

use reda_model::PcbDocument;
use reda_model::geom::Point;

use super::super::arcs::{self, ArcCorner, Part};
use super::super::pair::centre::{even, straight_on, straighten};
use super::super::push::Moved;
use super::super::{
    FellBack, ObstacleMode, Obstacles, Proposed, Smoothing, SmoothingOptions, Status, corner_path,
};
use super::*;

/// How finely an arc is drawn in the preview: a chord every 5°.
const CHORD_STEP: f64 = std::f64::consts::PI / 36.0;

/// The preview of the Multi-Track Tool's next click at `cursor`: from the starts, fresh
/// Lead-ins and the run they lead into; after the first click, the run ahead from its
/// end. A run onto a row of targets (`targets` by Track, else with auto-terminate the row
/// at the cursor) ends there with every end Lead-in. Reads `copper` and changes nothing.
///
/// Where the run crosses a Rule Area's edge that changes a width or a gap, the click ends
/// it at the edge and the route goes on past it ([`edges`]).
///
/// Until the first click, the Differential Pairs whose two starts are neighbours in the
/// order the Bundle gathers in ride inside it at their own width and gap
/// ([`paired`]); the click places them with the Lead-ins.
pub fn propose(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    cursor: Point,
    targets: Option<&[Point]>,
    s: &BundleSettings,
) -> BundleProposed {
    let aim = targets.map_or(cursor, middle);
    match paired(pcb, r, aim, s) {
        Some(with) => {
            let mut out = edges::within(copper, pcb, &with, (cursor, targets), s, 0);
            if out.lead_ins.is_some() {
                out.pairs = Some((with.pairs.clone(), with.widths.clone()));
            }
            out
        }
        None => edges::within(copper, pcb, r, (cursor, targets), s, 0),
    }
}

/// `r` before its first click with the pairs that ride inside it toward `aim`: those
/// whose two starts are neighbours in the order the starts lie across a run leaving
/// toward it, each Track of one at the pair's width. `None` where that changes nothing.
pub(super) fn paired(
    pcb: &PcbDocument,
    r: &BundleRoute,
    aim: Point,
    s: &BundleSettings,
) -> Option<BundleRoute> {
    if r.placed() {
        return None;
    }
    let points: Vec<Point> = r.starts.iter().map(|st| st.at).collect();
    let from = middle(&points);
    let heading = match corner_path(from, aim, s.corner(), s.posture)[..] {
        [a, b, ..] if a != b => delta(a, b),
        _ => return None,
    };
    let order = gather::order(&points, heading);
    let pairs = sizing::pairs_in(pcb, &r.starts, &order, (r.layer, &r.areas));
    if pairs.is_empty() && r.pairs.is_empty() {
        return None;
    }
    let mut with = BundleRoute { pairs, ..r.clone() };
    with.widths = with.widths_in(pcb, (r.layer, &r.areas));
    Some(with)
}

/// [`propose`] up to any Rule Area's edge.
///
/// The body is no obstacle to copper of any of the Bundle's Nets, so smoothing may take
/// it across a Pad of one Net that another Net's Track can't cross. Where a smoothed move
/// stops short so, the move is made again unsmoothed, and that one stands if it gets
/// through.
pub(super) fn propose_at(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    cursor: Point,
    targets: Option<&[Point]>,
    s: &BundleSettings,
) -> BundleProposed {
    let first = propose_in(copper, pcb, r, cursor, targets, s);
    if first.status != Status::Clipped || s.smoothing.route == Smoothing::Off {
        return first;
    }
    let plain = BundleSettings {
        smoothing: SmoothingOptions {
            route: Smoothing::Off,
            ..s.smoothing
        },
        ..*s
    };
    let again = propose_in(copper, pcb, r, cursor, targets, &plain);
    if again.status == Status::Clipped {
        first
    } else {
        BundleProposed {
            steps: first.steps + again.steps,
            ..again
        }
    }
}

/// [`propose`] in the settings `s` as they are.
fn propose_in(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    cursor: Point,
    targets: Option<&[Point]>,
    s: &BundleSettings,
) -> BundleProposed {
    let found;
    let targets = match targets {
        Some(t) => Some(t),
        None if s.auto_terminate => {
            // The order the route has, or the one its Lead-ins would take.
            // Gathered afresh only where the cursor is on copper of one of the Nets.
            let on_a_net = || {
                copper
                    .items_at(r.layer, cursor)
                    .iter()
                    .any(|i| r.starts.iter().any(|s| copper.net(*i) == Some(s.net)))
            };
            let layout = if r.placed() {
                Some((r.order.clone(), r.offsets.clone()))
            } else if !on_a_net() {
                None
            } else {
                fresh(copper, pcb, r, (cursor, None), s)
                    .and_then(|(g, _)| g.fits.or(g.shortest))
                    .map(|g| (g.order, g.offsets))
            };
            found = layout.and_then(|(order, offsets)| {
                auto_targets(copper, pcb, r, (&order, &offsets), cursor)
            });
            found.as_deref()
        }
        None => None,
    };
    let Some(run) = run(copper, pcb, r, cursor, targets, s) else {
        return only_placed(r);
    };
    let mode = s.mode();
    let violates = mode.violates();
    let count = r.starts.len();
    let body = body_move(copper, pcb, r, &run, s);
    let pushed = body
        .as_ref()
        .map_or_else(|| r.pushed.clone(), |b| b.pushed.clone());
    let moved = Moved::of(&pushed);
    let mut c = Centre::of(r, &run, body.as_ref(), s.corner);
    let in_run = |t: usize| run.order.contains(&t);
    let rails_now = lanes(&c.centre, heading(&c.centre), &run.order, &run.offsets);
    // The Lead-ins meet their Tracks where the run starts, and the end Lead-ins leave
    // them where it ends.
    let mut new_leads = run.lead_ins.clone();
    let mut ends = run.end_lead_ins.clone();
    if let Some(leads) = &mut new_leads {
        for t in (0..count).filter(|&t| in_run(t)) {
            let Some(&joint) = rails_now[t].first() else {
                continue;
            };
            let lead = &mut leads[t];
            if lead.len() > 1 {
                *lead.last_mut().expect("a Lead-in") = joint;
            } else if lead.last() != Some(&joint) {
                lead.push(joint);
            }
        }
    }
    if let Some(ends) = &mut ends {
        for t in (0..count).filter(|&t| in_run(t)) {
            if let (Some(first), Some(end)) = (ends[t].first_mut(), rails_now[t].last()) {
                *first = *end;
            }
        }
    }
    let leads: Vec<Vec<Point>> = new_leads.clone().unwrap_or_else(|| r.lead_ins.clone());
    let board = Board {
        copper,
        pcb,
        r,
        order: &run.order,
        offsets: &run.offsets,
        leads: &leads,
        moved: &moved,
        left: &left_copper(pcb, r),
        own: &own_copper(r),
    };
    let mut out = BundleProposed {
        status: Status::Clear,
        left_out: run.left_out.clone(),
        pushed: pushed.clone(),
        steps: body.as_ref().map_or(0, |b| b.steps),
        ..BundleProposed::default()
    };
    // The fresh Lead-ins must fit, unless the mode lets copper through.
    if let Some(leads) = &new_leads {
        let mut found = Obstacles::default();
        for &t in &run.order {
            found.extend(board.lead_hits(t, &leads[t]));
        }
        let crossed = run.order.iter().enumerate().any(|(i, &a)| {
            run.order[i + 1..]
                .iter()
                .any(|&b| !board.apart(a, &leads[a], b, &leads[b]))
        });
        if run.blocked || !found.is_empty() || crossed {
            if !violates {
                out.status = Status::Clipped;
                if found.is_empty() {
                    // Nothing in the Lead-ins' way: the body went round what lay on the
                    // way the run was to take, which turned it off the Lead-ins. That is
                    // what blocks the click.
                    found = ahead_hits(&board, &run);
                }
                out.obstacles.extend(found);
                out.blocked = c.centre.clone();
                out.blocked.insert(
                    0,
                    middle(&r.starts.iter().map(|st| st.at).collect::<Vec<_>>()),
                );
                out.fell_back = fell_back(mode);
                out.pushed = r.pushed.clone();
                out.tracks = only_placed(r).tracks;
                return out;
            }
            out.status = Status::Violating;
            if mode == ObstacleMode::Highlight {
                out.obstacles.extend(found);
            }
        }
    }
    let body_fell = body.as_ref().and_then(|b| b.fell_back);
    let rounded: Vec<usize> = Fitted::of(
        r,
        (&run.order, &run.offsets),
        &c.centre,
        &arc_corners(r, &c, body.as_ref(), s),
    )
    .centre
    .iter()
    .map(|f| f.vertex)
    .collect();
    let aim = targets.map_or(cursor, middle);
    check_ahead(
        &board,
        &run,
        &mut c,
        &mut ends,
        (body_fell, aim),
        &rounded,
        mode,
        &mut out,
    );
    let k = c.k;
    let new: Vec<Point> = c.centre[k.min(c.centre.len())..].to_vec();
    out.ends_route = ends.is_some();
    // A click places a run, never the Lead-ins alone.
    if new.len() < 2 && !out.ends_route {
        out.pushed = r.pushed.clone();
        let placed = only_placed(r).tracks;
        out.tracks = (0..count)
            .map(|t| BundleTrack {
                placed: placed[t].placed.clone(),
                place: if run.lead_ins.is_some() && in_run(t) {
                    leads[t].clone()
                } else {
                    Vec::new()
                },
                look_ahead: Vec::new(),
            })
            .collect();
        return out;
    }
    let (place, look_ahead) = if s.lookahead && !out.ends_route && new.len() > 2 {
        let n = new.len();
        (new[..n - 1].to_vec(), new[n - 2..].to_vec())
    } else {
        (new, Vec::new())
    };
    out.order = run.order.clone();
    out.offsets = run.offsets.clone();
    if run.lead_ins.is_some() {
        // Past a Rule Area's edge the route keeps the slack it gathered with.
        out.slack = if r.placed() { r.slack } else { slack(s) };
    }
    out.lead_ins = new_leads.clone();
    out.kept = c.kept;
    out.place = place;
    out.look_ahead = look_ahead;
    out.end_lead_ins = ends.clone();
    let corners = kept_arcs(&board, r, &run, &c, body.as_ref(), s);
    out.arcs = corners
        .iter()
        .filter(|a| c.centre[k..].contains(&a.at))
        .copied()
        .collect();
    let fitted = Fitted::of(r, (&run.order, &run.offsets), &c.centre, &corners);
    out.tracks = drawn(r, &run, &fitted, (k, out.place.len()), &new_leads, &ends);
    if let Some(targets) = targets.filter(|_| out.ends_route) {
        let (removes, note) = removal(copper, pcb, r, (targets, r.layer), &s.loops);
        out.removes = removes;
        out.note = note;
    }
    out
}

/// What the run `run` would meet on the board, each Track along its lane of the way it was
/// to take.
fn ahead_hits(board: &Board<'_>, run: &Run) -> Obstacles {
    let ahead = rails::dedup(&run.ahead);
    let mut found = Obstacles::default();
    if ahead.len() < 2 {
        return found;
    }
    let laid = lanes(&ahead, heading(&ahead), &run.order, &run.offsets);
    for &t in &run.order {
        for w in laid[t].windows(2) {
            found.extend(board.hits(t, w[0], w[1]));
        }
    }
    found
}

/// What the Multi-Track Tool shows with nothing ahead: only what is placed.
pub(super) fn only_placed(r: &BundleRoute) -> BundleProposed {
    BundleProposed {
        tracks: drawn_placed(r)
            .into_iter()
            .map(|placed| BundleTrack {
                placed,
                ..BundleTrack::default()
            })
            .collect(),
        pushed: r.pushed.clone(),
        ..BundleProposed::default()
    }
}

/// Each Track of the stretches before the last Rule Area edge the route crossed, as the
/// canvas draws it, by Track.
fn left_curves(r: &BundleRoute) -> Vec<Vec<Point>> {
    let mut out: Vec<Vec<Point>> = vec![Vec::new(); r.starts.len()];
    for stretch in &r.left {
        for (t, pieces) in stretch.geometry().iter().enumerate() {
            for p in curve(pieces) {
                if out[t].last() != Some(&p) {
                    out[t].push(p);
                }
            }
        }
    }
    out
}

/// Each Track as placed, as the canvas draws it: an arc as its chords.
fn drawn_placed(r: &BundleRoute) -> Vec<Vec<Point>> {
    r.geometry().iter().map(|pieces| curve(pieces)).collect()
}

/// `pieces` end to end as one line of points, each arc as its chords.
fn curve(pieces: &[reda_model::TrackGeometry]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::new();
    for piece in pieces {
        for p in arcs::chords(piece, CHORD_STEP) {
            if out.last() != Some(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// The body's whole path: what it places, its look-ahead, and on to the cursor where it
/// stopped short.
fn body_path(b: &Proposed) -> Vec<Point> {
    let mut path = b.place.clone();
    for &p in b.look_ahead.iter().chain(&b.blocked) {
        if path.last() != Some(&p) {
            path.push(p);
        }
    }
    path
}

/// The body from where the run ends (or starts) to the cursor or the end Lead-ins, routed
/// in the obstacle mode; `None` with nothing ahead. The Lead-ins meet the run square
/// across, in the direction it leaves the start and arrives at the end: where smoothing
/// would turn either, the move is not smoothed.
fn body_move(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    run: &Run,
    s: &BundleSettings,
) -> Option<Proposed> {
    let ahead = rails::dedup(&run.ahead);
    if ahead.len() < 2 {
        return None;
    }
    let mut placing: Vec<Vec<Vec<Point>>> =
        vec![run.lead_ins.clone().unwrap_or(r.lead_ins.clone())];
    if let Some(ends) = &run.end_lead_ins {
        placing.push(ends.clone());
    }
    let lay = (&run.order[..], &run.offsets[..]);
    let found = body::route(copper, pcb, r, lay, &ahead, &placing, s);
    let n = ahead.len();
    let reach = run
        .order
        .iter()
        .map(|&t| run.offsets[t].abs())
        .fold(0.0f64, f64::max);
    let turned = |b: &Proposed| {
        let path = body_path(b);
        let m = path.len();
        // Where smoothing reshaped what is placed, the run still leaves the placed
        // Lead-ins as it did.
        let reshaped = r.running()
            && b.kept.is_some_and(|k| {
                let mut centre = r.centre[..k.min(r.centre.len())].to_vec();
                centre.pop();
                centre.extend(&path);
                let centre = rails::dedup(&centre);
                centre.len() < 2
                    || !same_direction(delta(centre[0], centre[1]), delta(r.centre[0], r.centre[1]))
                    || cramped(&centre, reach)
            });
        m < 2
            || reshaped
            || (b.kept.is_none() && cramped(&rails::dedup(&path), reach) && !cramped(&ahead, reach))
            || (run.lead_ins.is_some()
                && !same_direction(delta(path[0], path[1]), delta(ahead[0], ahead[1])))
            || (run.end_lead_ins.is_some()
                && !same_direction(
                    delta(path[m - 2], path[m - 1]),
                    delta(ahead[n - 2], ahead[n - 1]),
                ))
    };
    let found = if turned(&found) && s.smoothing.route != Smoothing::Off {
        let plain = BundleSettings {
            smoothing: SmoothingOptions {
                route: Smoothing::Off,
                ..s.smoothing
            },
            ..*s
        };
        body::route(copper, pcb, r, lay, &ahead, &placing, &plain)
    } else {
        found
    };
    // The body lays one corner path from the run's start to its end. A run onto end
    // Lead-ins that is not one and that the body turned anyway is laid as it is shaped;
    // its Tracks are checked against the board after.
    let cornered = [s.posture, s.posture.flipped()]
        .into_iter()
        .any(|p| rails::dedup(&corner_path(ahead[0], ahead[n - 1], s.corner(), p)) == ahead);
    // So is a run whose body went off another way than its new Lead-ins lead: they would
    // meet it slanted, one from past where it starts.
    let astray = run.lead_ins.is_some() && {
        let path = body_path(&found);
        path.len() > 1 && !same_direction(delta(path[0], path[1]), delta(ahead[0], ahead[1]))
    };
    if astray || (run.end_lead_ins.is_some() && !cornered && turned(&found)) {
        return None;
    }
    Some(found)
}

/// Whether a corner of `centre` comes nearer the one before it (or the run's start) than
/// the Tracks' mitres there need, the outermost `reach` off the centreline: a Track's
/// corner lies that times the tangent of half the turn along each leg.
fn cramped(centre: &[Point], reach: f64) -> bool {
    let along = |i: usize| {
        let (a, v, b) = (centre[i - 1], centre[i], centre[i + 1]);
        let (u, w) = (delta(a, v), delta(v, b));
        let (u, w) = ((u.0 as f64, u.1 as f64), (w.0 as f64, w.1 as f64));
        let turn = (u.0 * w.1 - u.1 * w.0).atan2(u.0 * w.0 + u.1 * w.1).abs();
        reach * (turn / 2.0).tan()
    };
    let corners = centre.len().saturating_sub(1);
    (1..corners).any(|i| {
        let before = if i > 1 { along(i - 1) } else { 0.0 };
        let length = ((centre[i].x.0 - centre[i - 1].x.0) as f64)
            .hypot((centre[i].y.0 - centre[i - 1].y.0) as f64);
        length < before + along(i)
    })
}

/// Whether a piece of `centre`, which ends square across the run onto end Lead-ins, is
/// no longer than the mitres of the corners at its ends need, the outermost `reach` off
/// the centreline, plus `micro`: an inner Track would run back on itself, or have a
/// micro-segment there (one no longer than `micro`, to the nanometre the Tracks' points
/// are rounded to).
pub(super) fn cramped_to_its_end(centre: &[Point], reach: f64, micro: f64) -> bool {
    let n = centre.len();
    let along = |i: usize| {
        if i == 0 || i + 1 >= n {
            return 0.0;
        }
        let (u, w) = (
            delta(centre[i - 1], centre[i]),
            delta(centre[i], centre[i + 1]),
        );
        let (u, w) = ((u.0 as f64, u.1 as f64), (w.0 as f64, w.1 as f64));
        let turn = (u.0 * w.1 - u.1 * w.0).atan2(u.0 * w.0 + u.1 * w.1).abs();
        reach * (turn / 2.0).tan()
    };
    n >= 3
        && (1..n).any(|i| {
            let length = ((centre[i].x.0 - centre[i - 1].x.0) as f64)
                .hypot((centre[i].y.0 - centre[i - 1].y.0) as f64);
            length <= along(i - 1) + along(i) + micro + 1.0
        })
}

/// The whole centreline a click would leave.
struct Centre {
    centre: Vec<Point>,
    /// The index of the run's last placed point that stays: the move goes on from it.
    k: usize,
    /// How many placed points stay, where the move reshaped what is placed.
    kept: Option<usize>,
}

impl Centre {
    /// The placed run with the body's path (or the run ahead, with no body) on from it:
    /// smoothing that only runs the move straight on through placed points places nothing
    /// again; corners within a nanometre of straight go.
    fn of(r: &BundleRoute, run: &Run, body: Option<&Proposed>, corner: CornerMode) -> Centre {
        let ahead = rails::dedup(&run.ahead);
        let kept = body.and_then(|b| b.kept).filter(|_| r.running());
        // The path the body found, on to the cursor where it stopped short.
        let path: Vec<Point> = body.map_or_else(|| ahead.clone(), body_path);
        let (kept, path) = match kept {
            Some(m) if m >= 1 && m < r.centre.len() => {
                match straight_on(&r.centre[m - 1..], &path) {
                    Some(rest) => (None, rest),
                    None => (kept, path),
                }
            }
            _ => (kept, path),
        };
        let base = &r.centre[..kept.unwrap_or(r.centre.len())];
        let mut centre = base.to_vec();
        centre.pop();
        let k = centre.len();
        centre.extend(&path);
        let mut centre = rails::dedup(&centre);
        // Before the Tracks are checked, which then sees them as they are laid.
        straighten(&mut centre, k + 1);
        // An arc's corner is known by its place, and stays.
        if !corner.rounds() {
            even(&mut centre, k);
        }
        Centre { centre, k, kept }
    }
}

/// The corners the centreline would round: those placed before where the proposal starts,
/// then the body's.
fn arc_corners(
    r: &BundleRoute,
    c: &Centre,
    body: Option<&Proposed>,
    s: &BundleSettings,
) -> Vec<ArcCorner> {
    if !s.corner.rounds() || c.centre.is_empty() {
        return Vec::new();
    }
    let (centre, k) = (&c.centre, c.k);
    let before = &centre[..=k.min(centre.len() - 1)];
    r.centre_arcs
        .iter()
        .filter(|a| before[..before.len() - 1].contains(&a.at))
        .copied()
        .chain(body.map_or(&[][..], |b| &b.arcs[..]).iter().copied())
        .collect()
}

/// The arcs: those placed before where the proposal starts, then the body's, each kept
/// only where every Track's arc keeps the rules.
fn kept_arcs(
    board: &Board<'_>,
    r: &BundleRoute,
    run: &Run,
    c: &Centre,
    body: Option<&Proposed>,
    s: &BundleSettings,
) -> Vec<ArcCorner> {
    let corners = arc_corners(r, c, body, s);
    if s.mode().violates() || corners.is_empty() {
        return corners;
    }
    round::kept(
        board.pcb,
        r,
        (&run.order, &run.offsets),
        &c.centre,
        &corners,
        &|t, arc| !board.shape_hits(t, arc).is_empty(),
    )
}

/// Every Track the body stands for, segment by segment, each against the board per Net
/// and kept its pitch from every other Track so far: the body is no obstacle to itself.
/// Where one breaks a rule the run is clipped there and the end Lead-ins dropped; else
/// the end Lead-ins, from where the run arrives, must fit: where they don't, the Bundle
/// stops short of `aim`, where it was going.
#[allow(clippy::too_many_arguments, reason = "the move's whole state")]
fn check_ahead(
    board: &Board<'_>,
    run: &Run,
    c: &mut Centre,
    ends: &mut Option<Vec<Vec<Point>>>,
    (body_fell, aim): (Option<FellBack>, Point),
    rounded: &[usize],
    mode: ObstacleMode,
    out: &mut BundleProposed,
) {
    let rails_now = lanes(&c.centre, heading(&c.centre), &run.order, &run.offsets);
    // Only the Tracks in the run take part; one left out has no rail.
    let tracks = &run.order;
    let sub = Sub { board, tracks };
    let rails: Vec<Vec<Point>> = tracks.iter().map(|&t| rails_now[t].clone()).collect();
    let checked = parallel::check_run(
        &sub,
        &c.centre,
        &rails,
        c.k,
        (board.r.micro, &|v| rounded.contains(&v)),
        mode,
    );
    if checked.violating {
        out.status = Status::Violating;
    }
    out.obstacles.extend(checked.obstacles);
    if let Some((i, clip)) = checked.blocked_at {
        let mut ghost = vec![clip];
        ghost.extend_from_slice(&c.centre[i + 1..]);
        out.blocked = ghost;
        c.centre.truncate(i + 1);
        if c.centre.last() != Some(&clip) {
            c.centre.push(clip);
        }
        out.status = Status::Clipped;
        out.fell_back = body_fell
            .filter(|f| f.to == ObstacleMode::Stop)
            .or(fell_back(mode));
        *ends = None;
        return;
    }
    // Every Track keeps the rules all the way: a fallback to `stop` the body needed
    // stopped nothing.
    out.fell_back = body_fell.filter(|f| f.to != ObstacleMode::Stop);
    let Some(e) = ends.as_ref() else {
        return;
    };
    let mut found = Obstacles::default();
    for &t in &run.order {
        found.extend(board.lead_hits(t, &e[t]));
    }
    let crossed = run.order.iter().enumerate().any(|(i, &a)| {
        run.order[i + 1..]
            .iter()
            .any(|&b| !board.apart(a, &e[a], b, &e[b]))
    });
    if found.is_empty() && !crossed {
        return;
    }
    if mode.violates() {
        out.status = Status::Violating;
        if mode == ObstacleMode::Highlight {
            out.obstacles.extend(found);
        }
    } else {
        out.obstacles.extend(found);
        out.status = Status::Clipped;
        out.fell_back = fell_back(mode);
        out.blocked = vec![*c.centre.last().expect("a run"), aim];
        *ends = None;
    }
}

/// The Tracks `tracks` of `board`, renumbered in that order.
struct Sub<'a, 'b> {
    board: &'a Board<'b>,
    tracks: &'a [usize],
}

impl parallel::Lanes for Sub<'_, '_> {
    fn count(&self) -> usize {
        self.tracks.len()
    }

    fn ends(&self, c: [Point; 2]) -> Vec<Point> {
        let all = parallel::Lanes::ends(self.board, c);
        self.tracks.iter().map(|&t| all[t]).collect()
    }

    fn hits(&self, n: usize, a: Point, b: Point) -> Obstacles {
        self.board.run_hits(self.tracks[n], a, b)
    }

    fn least(&self, n: usize, m: usize) -> f64 {
        parallel::Lanes::least(self.board, self.tracks[n], self.tracks[m])
    }

    fn poor(&self, n: usize, rail: &[Point], end: Point) -> bool {
        parallel::Lanes::poor(self.board, self.tracks[n], rail, end)
    }
}

/// Each Track as drawn: what is placed solid, what the click places (from centreline
/// point `k` on, `n_place` points, the new Lead-ins first and the end Lead-ins last), and
/// the look-ahead tail.
fn drawn(
    r: &BundleRoute,
    run: &Run,
    fitted: &Fitted,
    (k, n_place): (usize, usize),
    new_leads: &Option<Vec<Vec<Point>>>,
    ends: &Option<Vec<Vec<Point>>>,
) -> Vec<BundleTrack> {
    let before = left_curves(r);
    (0..r.starts.len())
        .map(|t| {
            if !run.order.contains(&t) {
                return BundleTrack::default();
            }
            let mut placed = before[t].clone();
            if r.running() {
                let lead = &r.lead_ins[t];
                placed.extend(&lead[..lead.len().saturating_sub(1)]);
            }
            let mut place: Vec<Point> = match new_leads {
                Some(leads) => {
                    let mut l = leads[t].clone();
                    l.pop();
                    l
                }
                None => Vec::new(),
            };
            let mut look_ahead: Vec<Point> = Vec::new();
            let pieces = arcs::pieces(&fitted.points[t], &fitted.fillets[t]);
            let last = (k + n_place).saturating_sub(1);
            for (part, piece) in pieces {
                let j = match part {
                    Part::Segment(j) | Part::Corner(j) => j,
                };
                let into = if j < k && r.running() {
                    &mut placed
                } else if j < last {
                    &mut place
                } else {
                    &mut look_ahead
                };
                for p in arcs::chords(&piece, CHORD_STEP) {
                    if into.last() != Some(&p) {
                        into.push(p);
                    }
                }
            }
            // Where a stretch ends, the next goes on from it.
            if let Some(&end) = placed.last()
                && place.first() != Some(&end)
            {
                place.insert(0, end);
            }
            if let Some(ends) = ends {
                place.extend(ends[t].iter().skip(1));
            }
            if let Some(&end) = place.last()
                && !look_ahead.is_empty()
                && look_ahead.first() != Some(&end)
            {
                look_ahead.insert(0, end);
            }
            BundleTrack {
                placed: rails::dedup(&placed),
                place: rails::dedup(&place),
                look_ahead,
            }
        })
        .collect()
}
