//! [`propose`]: the pair Tool's next click at the cursor, step by step.
//!
//! 1. [`run`]: where the run goes on from (its end, or fresh Lead-ins), and onto a target
//!    pair the end Lead-ins.
//! 2. [`body_move`]: the centreline ahead routed as one body in the obstacle mode.
//! 3. [`Centre::of`]: the whole centreline the click would leave, with jogs and
//!    near-straight corners taken out.
//! 4. [`joined`] and [`check_lead_ins`]: the Lead-ins joined to the Tracks, and new ones
//!    checked.
//! 5. [`check_ahead`]: both Tracks checked along the run, clipped where they break a rule,
//!    and the end Lead-ins checked.
//! 6. [`kept_arcs`]: the rounded corners whose arcs keep the rules.
//! 7. [`drawn`]: each Net's Track as the canvas draws it.

use super::*;

/// The preview of the pair Tool's next click at `cursor`: from the starts, fresh Lead-ins
/// and the run they lead into; after the first click, the run ahead from its end. A run
/// onto a target pair (`targets`, else with auto-terminate the pair under the cursor) ends
/// there with both end Lead-ins. Reads `copper` and changes nothing.
pub fn propose(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    cursor: Point,
    targets: Option<[Point; 2]>,
    s: &PairSettings,
) -> PairProposed {
    within(copper, pcb, r, (cursor, targets), s, 0)
}

/// [`propose`] with `edges` Rule Area edges already gone past on the way to `cursor`.
pub(super) fn within(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    (cursor, targets): (Point, Option<[Point; 2]>),
    s: &PairSettings,
    edges: usize,
) -> PairProposed {
    let out = aimed(copper, pcb, r, cursor, targets, s, true);
    let on = (cursor, targets, edges);
    // Before a Rule Area's edge the click may split round what its centreline runs into,
    // narrow through a tight spot, or widen past one: each ends the run as an edge does.
    if let Some(cut) = split::split(copper, pcb, r, s, on, &out)
        .or_else(|| shrink::widened(copper, pcb, r, s, (cursor, targets, edges + 1), &out))
        .or_else(|| shrink::narrowed(copper, pcb, r, s, (cursor, targets, edges + 1), &out))
    {
        return cut;
    }
    edges::cut(copper, pcb, r, s, (cursor, targets, edges), out)
}

/// [`propose`], onto `targets` that are copper to end on when `ending` (and loop removal is
/// worked out there), or a Layer change's Vias when not.
pub(super) fn aimed(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    cursor: Point,
    targets: Option<[Point; 2]>,
    s: &PairSettings,
    ending: bool,
) -> PairProposed {
    let targets = targets.or_else(|| {
        let pair = pcb.diff_pair(r.pair)?;
        s.auto_terminate
            .then(|| targets_at(pcb, copper, pair, r.layer, cursor, r.pitch(), &r.objects))
            .flatten()
    });
    let Some(mut run) = run(copper, pcb, r, cursor, targets, s) else {
        // Nothing ahead (the cursor on the run's end): only what is placed.
        return only_placed(r);
    };
    let mode = s.mode();
    let body = body_move(copper, pcb, r, &run, s);
    let pushed = body
        .as_ref()
        .map_or_else(|| r.pushed.clone(), |b| b.pushed.clone());
    let moved = Moved::of(&pushed);
    let board = (copper, pcb, &moved);
    let mut c = Centre::of(pcb, r, &run, body.as_ref(), s);
    if let Some(targets) = targets.filter(|_| run.end_lead_ins.is_some())
        && let Some((centre, ends)) =
            leads::onto_run_line(copper, pcb, r, (run.first, &c.centre), targets, s)
        && shrink::clear(board, r, run.first, centre[0], centre[1])
    {
        c = Centre {
            centre,
            k: 0,
            kept: r.placed().then_some(1),
            moved_corners: Vec::new(),
        };
        run.end_lead_ins = Some(ends);
    }
    let mut out = PairProposed {
        status: Status::Clear,
        pushed: pushed.clone(),
        steps: body.as_ref().map_or(0, |b| b.steps),
        ..PairProposed::default()
    };
    let (new_leads, mut ends) = joined(r, &run, &c.centre);
    if let Some(stopped) = check_lead_ins(board, r, new_leads.as_ref(), &c.centre, mode, &mut out) {
        return stopped;
    }
    let leads = new_leads.clone().unwrap_or_else(|| r.lead_ins.clone());
    let body_fell = body.as_ref().and_then(|b| b.fell_back);
    let lanes = PairLanes {
        board,
        r,
        first: run.first,
        leads: &leads,
    };
    let aim = targets.map_or(cursor, mid);
    // The corners whose arcs fit their legs: a Track folds back only at a sharp one.
    let rounded: Vec<usize> = centre_fillets(r, &c.centre, &arc_corners(r, &c, body.as_ref(), s))
        .iter()
        .map(|f| f.vertex)
        .collect();
    check_ahead(
        &lanes,
        &mut c,
        &mut ends,
        (body_fell, aim),
        &rounded,
        s,
        &mut out,
    );
    let k = c.k;
    let new: Vec<Point> = c.centre[k..].to_vec();
    out.ends_route = ends.is_some();
    // A click places a run, never the Lead-ins alone.
    if new.len() < 2 && !out.ends_route {
        out.pushed = r.pushed.clone();
        out.tracks = [0, 1].map(|i| PairTrack {
            placed: if r.placed() {
                drawn_placed(r)[i].clone()
            } else {
                Vec::new()
            },
            place: if run.lead_ins.is_some() {
                leads[i].clone()
            } else {
                Vec::new()
            },
            look_ahead: Vec::new(),
        });
        return out;
    }
    let (place, look_ahead) = if s.lookahead && !out.ends_route && new.len() > 2 {
        let n = new.len();
        (new[..n - 1].to_vec(), new[n - 2..].to_vec())
    } else {
        (new, Vec::new())
    };
    out.first = Some(run.first);
    out.lead_ins = new_leads.clone();
    out.kept = c.kept;
    out.place = place;
    out.look_ahead = look_ahead;
    out.end_lead_ins = ends.clone();
    let (corners, fillets) = kept_arcs(board, r, &run, &c, body.as_ref(), s);
    out.arcs = corners
        .iter()
        .filter(|a| c.centre[k..].contains(&a.at))
        .copied()
        .collect();
    let rails_drawn = Rails::fitted(r, run.first, &c.centre, &fillets);
    out.tracks = drawn(r, &rails_drawn, k, out.place.len(), &new_leads, &ends);
    if let Some(targets) = targets.filter(|_| out.ends_route && ending) {
        let (removes, note) = removal(copper, pcb, r, targets, &s.loops);
        out.removes = removes;
        out.note = note;
    }
    out
}

/// What the pair Tool shows with nothing ahead: only what is placed.
fn only_placed(r: &PairRoute) -> PairProposed {
    PairProposed {
        tracks: drawn_placed(r).map(|placed| PairTrack {
            placed,
            ..PairTrack::default()
        }),
        pushed: r.pushed.clone(),
        ..PairProposed::default()
    }
}

/// The body from where the run ends (or starts) to the cursor or the end Lead-ins, routed
/// in the obstacle mode; `None` with nothing ahead. The Lead-ins meet the run square
/// across, in the direction it leaves the start and arrives at the end: where smoothing
/// would turn either, the move is not smoothed.
fn body_move(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    run: &Run,
    s: &PairSettings,
) -> Option<super::super::Proposed> {
    let ahead = rails::dedup(&run.ahead);
    if ahead.len() < 2 {
        return None;
    }
    let leads = run.lead_ins.as_ref().unwrap_or(&r.lead_ins);
    let mut placing: Vec<&[Point]> = leads.iter().map(Vec::as_slice).collect();
    if let Some(ends) = &run.end_lead_ins {
        placing.extend(ends.iter().map(Vec::as_slice));
    }
    let found = body::route(copper, pcb, r, &ahead, &placing, s);
    let n = ahead.len();
    let turned = |b: &super::super::Proposed| {
        let path = body_path(b);
        let m = path.len();
        // Where smoothing reshaped what is placed, the run still leaves the placed
        // Lead-ins as it did.
        let reshaped = r.placed()
            && b.kept.is_some_and(|k| {
                let mut centre = r.centre[..k.min(r.centre.len())].to_vec();
                centre.pop();
                centre.extend(&path);
                let centre = rails::dedup(&centre);
                centre.len() < 2
                    || !same_direction(delta(centre[0], centre[1]), delta(r.centre[0], r.centre[1]))
            });
        m < 2
            || reshaped
            || (run.lead_ins.is_some()
                && !same_direction(delta(path[0], path[1]), delta(ahead[0], ahead[1])))
            || (run.end_lead_ins.is_some()
                && !same_direction(
                    delta(path[m - 2], path[m - 1]),
                    delta(ahead[n - 2], ahead[n - 1]),
                ))
    };
    let found = if turned(&found) && s.smoothing.route != Smoothing::Off {
        let plain = PairSettings {
            smoothing: SmoothingOptions {
                route: Smoothing::Off,
                ..s.smoothing
            },
            ..*s
        };
        body::route(copper, pcb, r, &ahead, &placing, &plain)
    } else {
        found
    };
    // The body lays one corner path from the run's start to its end. A run onto end
    // Lead-ins that is not one (a jog across onto their line) and that the body turned
    // anyway is laid as it is shaped; its Tracks are checked against the board after.
    let cornered = [s.posture, s.posture.flipped()]
        .into_iter()
        .any(|p| rails::dedup(&corner_path(ahead[0], ahead[n - 1], s.corner, p)) == ahead);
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

/// The whole centreline a click would leave.
pub(super) struct Centre {
    pub(super) centre: Vec<Point>,
    /// The index of the run's last placed point that stays: the move goes on from it.
    pub(super) k: usize,
    /// How many placed points stay, where the move reshaped what is placed.
    pub(super) kept: Option<usize>,
    /// Placed corners a jog to the end Lead-ins moved, from where to where.
    pub(super) moved_corners: Vec<(Point, Point)>,
}

impl Centre {
    /// The placed run with the body's path (or the run ahead, with no body) on from it:
    /// smoothing that only runs the move straight on through placed points places nothing
    /// again; jogs within the gap's slack are taken out, a placed piece moved onto the end
    /// Lead-ins' line placed again from the corner before it; corners within a nanometre
    /// of straight go.
    fn of(
        pcb: &PcbDocument,
        r: &PairRoute,
        run: &Run,
        body: Option<&super::super::Proposed>,
        s: &PairSettings,
    ) -> Centre {
        let ahead = rails::dedup(&run.ahead);
        let kept = body.and_then(|b| b.kept).filter(|_| r.placed());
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
        let mut k = centre.len();
        let mut kept = kept;
        centre.extend(&path);
        let mut centre = rails::dedup(&centre);
        let mut moved_corners: Vec<(Point, Point)> = Vec::new();
        // In Any Angle only a walk round makes jogs, and the run's last point stays where
        // the cursor puts it.
        let any = s.corner == CornerMode::Any;
        if let Some(slack) = jog_slack(pcb, r, if any { CornerMode::Deg45 } else { s.corner }) {
            let was = centre.clone();
            let end_fixed = run.end_lead_ins.is_some();
            if let Some(m) = unjog(&mut centre, k + 1, (end_fixed, any), slack).map(|m| m.max(1)) {
                moved_corners = (m..=k)
                    .filter(|&i| i < centre.len())
                    .map(|i| (was[i], centre[i]))
                    .collect();
                k = m - 1;
                kept = Some(m);
            }
        }
        // Before the Tracks are checked, which then sees them as they are laid.
        straighten(&mut centre, k + 1);
        // At the least gap no rounding of a piece a nanometre askew holds it to one.
        if r.spacing().least && !s.corner.rounds() {
            centre::even(&mut centre, k);
        }
        Centre {
            centre,
            k,
            kept,
            moved_corners,
        }
    }
}

/// The run's Track `i` along `c`.
fn rail_of(r: &PairRoute, first: Side, i: usize, c: &[Point]) -> Vec<Point> {
    let side = if i == 0 { first } else { first.other() };
    rails::rail(c, heading(c), side, first, r.spacing())
}

/// Both Nets' Lead-ins, positive first, where there are any.
type LeadPaths = Option<[Vec<Point>; 2]>;

/// The new Lead-ins and the end Lead-ins of `run`, each joined to its Track's first or
/// last point along `centre`.
fn joined(r: &PairRoute, run: &Run, centre: &[Point]) -> (LeadPaths, LeadPaths) {
    let mut new_leads = run.lead_ins.clone();
    let mut ends = run.end_lead_ins.clone();
    if let Some(leads) = &mut new_leads {
        for (i, lead) in leads.iter_mut().enumerate() {
            let Some(&joint) = rail_of(r, run.first, i, centre).first() else {
                continue;
            };
            if lead.len() > 1 {
                *lead.last_mut().expect("a Lead-in") = joint;
            } else if lead.last() != Some(&joint) {
                lead.push(joint);
            }
        }
    }
    if let Some(ends) = &mut ends {
        for (i, lead) in ends.iter_mut().enumerate() {
            let Some(&joint) = rail_of(r, run.first, i, centre).last() else {
                continue;
            };
            // A target on its Track's line, but for a few nanometres of rounding, stays: the
            // route goes on from it past a Rule Area's edge.
            if lead.len() > 1 {
                lead[0] = joint;
            } else if lead.first() != Some(&joint) {
                lead.insert(0, joint);
            }
        }
    }
    (new_leads, ends)
}

/// The new Lead-ins must fit, unless the mode lets copper through: where they don't, the
/// pair stops at its starts, and this is the whole proposal.
fn check_lead_ins(
    board: (&Copper, &PcbDocument, &Moved),
    r: &PairRoute,
    new_leads: Option<&[Vec<Point>; 2]>,
    centre: &[Point],
    mode: ObstacleMode,
    out: &mut PairProposed,
) -> Option<PairProposed> {
    let leads = new_leads?;
    let found: Obstacles = (0..2).fold(Obstacles::default(), |mut o, i| {
        o.extend(path_hits(board, r, i, &leads[i]));
        o
    });
    let crossed = !apart(board.1, r, &leads[0], &leads[1]);
    if found.is_empty() && !crossed {
        return None;
    }
    if !mode.violates() {
        out.status = Status::Clipped;
        out.obstacles.extend(found);
        out.blocked = centre.to_vec();
        out.blocked.insert(0, mid(r.starts));
        out.fell_back = fell_back(mode);
        out.pushed = r.pushed.clone();
        out.tracks = drawn_placed(r).map(|placed| PairTrack {
            placed,
            ..PairTrack::default()
        });
        return Some(std::mem::take(out));
    }
    out.status = Status::Violating;
    if mode == ObstacleMode::Highlight {
        out.obstacles.extend(found);
    }
    None
}

/// Whether an end Lead-in of `ends` (each from where it joins its Track on) joins its
/// Track's last piece in `rails` sharper than the board's `acute_angle` rule passes: a
/// last leg the inside Track's mitre takes whole, the Lead-in then turning back along
/// the piece before.
fn sharp_joins(pcb: &PcbDocument, rails: &[Vec<Point>; 2], ends: &[Vec<Point>; 2]) -> bool {
    let Some(min) = super::super::smoothing::sharpest_join(pcb) else {
        return false;
    };
    rails.iter().zip(ends).any(|(rail, lead)| {
        let Some(&at) = rail.last() else {
            return false;
        };
        let before = rail.iter().rev().find(|&&p| p != at);
        let after = lead.iter().find(|&&p| p != at);
        before
            .zip(after)
            .is_some_and(|(&a, &b)| super::super::smoothing::join_angle(a, at, b) < min)
    })
}

/// Both Tracks the body stands for, segment by segment, each against the board per Net,
/// and each kept the pitch from the other Net's Track so far: the body is no obstacle to
/// itself, and in a U narrower than the pitch the inner Track folds over and the two
/// Nets' Tracks meet across it. Where one breaks a rule the run is clipped there and the
/// end Lead-ins dropped; else the end Lead-ins, from where the run arrives, must fit:
/// where they don't, the pair stops short of `aim`, where it was going.
fn check_ahead(
    lanes: &PairLanes<'_>,
    c: &mut Centre,
    ends: &mut Option<[Vec<Point>; 2]>,
    (body_fell, aim): (Option<FellBack>, Point),
    rounded: &[usize],
    s: &PairSettings,
    out: &mut PairProposed,
) {
    let (r, first, mode) = (lanes.r, lanes.first, s.mode());
    let (_, pcb, _) = lanes.board;
    let rails_now = [
        rail_of(r, first, 0, &c.centre),
        rail_of(r, first, 1, &c.centre),
    ];
    let checked = parallel::check_run(
        lanes,
        &c.centre,
        &rails_now,
        c.k,
        (r.micro, &|v| rounded.contains(&v)),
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
    // Both Tracks keep the rules all the way: a fallback to `stop` the body needed
    // stopped nothing.
    out.fell_back = body_fell.filter(|f| f.to != ObstacleMode::Stop);
    // Where the run arrives turned (a walk round), the end Lead-ins must still fit.
    let Some(e) = ends.as_ref() else {
        return;
    };
    let mut found = Obstacles::default();
    for (i, lead) in e.iter().enumerate() {
        found.extend(path_hits(lanes.board, r, i, lead));
    }
    if found.is_empty() && apart(pcb, r, &e[0], &e[1]) && !sharp_joins(pcb, &rails_now, e) {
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

/// The corners the centreline would round: those placed before where the proposal starts,
/// then the body's.
fn arc_corners(
    r: &PairRoute,
    c: &Centre,
    body: Option<&super::super::Proposed>,
    s: &PairSettings,
) -> Vec<ArcCorner> {
    if !s.corner.rounds() {
        return Vec::new();
    }
    let (centre, k) = (&c.centre, c.k);
    let before = &centre[..=k.min(centre.len() - 1)];
    r.centre_arcs
        .iter()
        .filter_map(
            |a| match c.moved_corners.iter().find(|(from, _)| *from == a.at) {
                Some(&(_, to)) => centre.contains(&to).then_some(ArcCorner { at: to, ..*a }),
                None => before[..before.len() - 1].contains(&a.at).then_some(*a),
            },
        )
        .chain(body.map_or(&[][..], |b| &b.arcs[..]).iter().copied())
        .collect()
}

/// The arcs: those placed before where the proposal starts, then the body's, each kept
/// only where both Tracks' arcs keep the rules, and the centreline's fillets they make.
fn kept_arcs(
    board: (&Copper, &PcbDocument, &Moved),
    r: &PairRoute,
    run: &Run,
    c: &Centre,
    body: Option<&super::super::Proposed>,
    s: &PairSettings,
) -> (Vec<ArcCorner>, Vec<Fillet>) {
    let (_, pcb, _) = board;
    let (centre, k) = (&c.centre, c.k);
    let mut corners = arc_corners(r, c, body, s);
    let mut fillets = centre_fillets(r, centre, &corners);
    if s.mode().violates() {
        return (corners, fillets);
    }
    let fitted = Rails::fitted(r, run.first, centre, &fillets);
    let bad: Vec<usize> = fillets
        .iter()
        .map(|f| f.vertex)
        .filter(|&v| v >= k)
        .filter(|&v| {
            (0..2).any(|n| {
                fitted.fillets[n]
                    .iter()
                    .any(|g| g.vertex == v && !shape_hits(board, r, n, &g.geometry()).is_empty())
            })
        })
        .collect();
    fillets.retain(|f| !bad.contains(&f.vertex));
    corners.retain(|a| !bad.iter().any(|&v| centre[v] == a.at));
    // An arc the pair's own run crowds goes sharp, a placed one too, as it commits.
    loop {
        let bad = crowded(pcb, r, &Rails::fitted(r, run.first, centre, &fillets));
        if bad.is_empty() {
            return (corners, fillets);
        }
        fillets.retain(|f| !bad.contains(&f.vertex));
        corners.retain(|a| !bad.iter().any(|&v| centre[v] == a.at));
    }
}

/// Each Net's Track as drawn: what is placed solid, what the click places (from centreline
/// point `k` on, `n_place` points, the new Lead-ins first and the end Lead-ins last), and
/// the look-ahead tail.
fn drawn(
    r: &PairRoute,
    rails_drawn: &Rails,
    k: usize,
    n_place: usize,
    new_leads: &Option<[Vec<Point>; 2]>,
    ends: &Option<[Vec<Point>; 2]>,
) -> [PairTrack; 2] {
    [0, 1].map(|i| {
        let mut placed = if r.placed() {
            r.lead_ins[i].clone()
        } else {
            Vec::new()
        };
        placed.pop();
        let mut place: Vec<Point> = match new_leads {
            Some(leads) => {
                let mut l = leads[i].clone();
                l.pop();
                l
            }
            None => Vec::new(),
        };
        let mut look_ahead: Vec<Point> = Vec::new();
        let pieces = arcs::pieces(&rails_drawn.points[i], &rails_drawn.fillets[i]);
        let last = (k + n_place).saturating_sub(1);
        for (part, piece) in pieces {
            let j = match part {
                Part::Segment(j) | Part::Corner(j) => j,
            };
            let into = if j < k && r.placed() {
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
            place.extend(ends[i].iter().skip(1));
        }
        if let Some(&end) = place.last()
            && !look_ahead.is_empty()
            && look_ahead.first() != Some(&end)
        {
            look_ahead.insert(0, end);
        }
        PairTrack {
            placed: rails::dedup(&placed),
            place: rails::dedup(&place),
            look_ahead,
        }
    })
}

/// The body's whole path: what it places, its look-ahead, and on to the cursor where it
/// stopped short.
pub(super) fn body_path(b: &super::super::Proposed) -> Vec<Point> {
    let mut path = b.place.clone();
    for &p in b.look_ahead.iter().chain(&b.blocked) {
        if path.last() != Some(&p) {
            path.push(p);
        }
    }
    path
}
