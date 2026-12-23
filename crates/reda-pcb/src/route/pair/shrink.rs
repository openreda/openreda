//! A pair's auto-shrink: with
//! `pcb.route.auto_shrink` on, the pair narrows to `width.min` and `gap.min` together
//! through a tight spot, and returns to its values past it.
//!
//! - **When,** as for a Bundle ([`super::super::bundle`]): in `push`, `hug_push` and
//!   `walkaround` (and the automatic modes, which act as `push`), where the pair at its
//!   values doesn't get through or goes round, and narrowed it gets through, by a shorter
//!   way where it went round.
//! - **The tight spot** is where the pair at its values would break a rule along the
//!   narrowed way. The pair narrows a little before it and widens again a little past it,
//!   a stretch of its own ended as at a Rule Area's edge on each side ([`super::tight`]).

use super::super::stagger::Chain;
use super::edges::MAX_EDGES;
use super::tight::{Frame, Onward, ended, length, shown_on, through};
use super::*;

/// Kept beyond the least gap: where a Track's corners round to the nanometre on a slant,
/// the two come up to 2 nm nearer, which at the least gap itself DRC would flag.
const ROUNDING: Nm = Nm(2);

/// The width and gap `r` narrows to inside `areas`: the rule's `min` of each, where it has
/// one and it is less, the gap with [`ROUNDING`].
pub(super) fn narrow(pcb: &PcbDocument, r: &PairRoute, areas: &[Uuid]) -> Option<(Nm, Nm)> {
    let limits = limits_in(pcb, pcb.diff_pair(r.pair)?, r.layer, areas);
    let (width, gap) = sized_in(pcb, pcb.diff_pair(r.pair)?, r.layer, areas, &r.sizing);
    Some((
        limits.width.min.map_or(width, |m| m.min(width)),
        limits.gap.min.map_or(gap, |m| (m + ROUNDING).min(gap)),
    ))
}

/// The pair at `width` and `gap` along the centre piece `a`–`b`: whether both Tracks keep
/// clear of the board.
pub(super) fn clear(
    board: (&Copper, &PcbDocument, &Moved),
    r: &PairRoute,
    first: Side,
    a: Point,
    b: Point,
) -> bool {
    a == b
        || (rails::rails(&[a, b], delta(a, b), first, r.spacing()).iter())
            .enumerate()
            .all(|(i, rail)| hits(board, r, i, rail[0], rail[1]).is_empty())
}

/// Where along `path` the pair of `r`, at its width and gap, first breaks a rule (`first`)
/// or last does, to within a few micrometres; `None` where it keeps clear all along.
fn tight(
    (copper, pcb): (&Copper, &PcbDocument),
    r: &PairRoute,
    side: Side,
    path: &[Point],
    first: bool,
) -> Option<f64> {
    let moved = Moved::of(&r.pushed);
    let clear = |a: Point, b: Point| clear((copper, pcb, &moved), r, side, a, b);
    let mut at = 0.0;
    let mut found = None;
    for w in path.windows(2) {
        let l = start::distance(w[0], w[1]);
        if !clear(w[0], w[1]) {
            let frame = Frame::new(w[0], delta(w[0], w[1]));
            // Halve toward the first (or the last) place it breaks one.
            let (mut lo, mut hi) = (0.0, l);
            while hi - lo > 5_000.0 {
                let mid = (lo + hi) / 2.0;
                let p = frame.point(mid, 0.0);
                let ok = if first {
                    clear(w[0], p)
                } else {
                    clear(p, w[1])
                };
                if ok == first {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            found = Some(at + if first { lo } else { hi });
            if first {
                return found;
            }
        }
        at += l;
    }
    found
}

/// The point `d` along `path` as a frame along its piece there, and how much of the piece
/// is before and after it.
fn along(path: &[Point], d: f64) -> Option<(Frame, f64, f64)> {
    let mut left = d;
    for w in path.windows(2) {
        let l = start::distance(w[0], w[1]);
        if l > 0.0 && left <= l {
            let heading = delta(w[0], w[1]);
            let at = Frame::new(w[0], heading).point(left.round(), 0.0);
            return Some((Frame::new(at, heading), left, l - left));
        }
        left -= l;
    }
    None
}

/// The room a change between two pitches takes along the run: twice what each Track moves,
/// and the wider pair's two widths.
fn room(r: &PairRoute, a: (Nm, Nm), b: (Nm, Nm)) -> f64 {
    let step = ((a.0 + a.1).0 - (b.0 + b.1).0).abs() as f64 / 2.0;
    2.0 * step + 2.0 * a.0.0.max(b.0.0) as f64 + r.micro.0 as f64
}

/// The click `r` would place toward `cursor` narrowed through the tight spot that `out`,
/// the click at the pair's values, doesn't get through or goes round. `None` where
/// auto-shrink doesn't apply or narrowing doesn't help.
pub(super) fn narrowed(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    s: &PairSettings,
    (cursor, targets, n): (Point, Option<[Point; 2]>, usize),
    out: &PairProposed,
) -> Option<PairProposed> {
    if !s.auto_shrink || !s.goes_round() || r.shrunk || n >= MAX_EDGES {
        return None;
    }
    let (width, gap) = narrow(pcb, r, &r.areas)?;
    if (width, gap) == (r.width, r.gap) {
        return None;
    }
    let whole = |p: &PairProposed| {
        let mut path = p.place.clone();
        path.extend(p.look_ahead.iter().skip(1));
        path
    };
    let straight = |path: &[Point]| {
        path.first().is_none_or(|&from| {
            length(path) <= length(&corner_path(from, cursor, s.corner, s.posture)) + 1.0
        })
    };
    let way = whole(out);
    if out.places() && through(out) && straight(&way) {
        return None;
    }
    let onward = Onward {
        width,
        gap,
        shrunk: true,
    };
    // Narrowed from where the run ends now, or from the starts.
    let now = r.placed().then(|| narrowed_now(r, onward)).flatten();
    let trial_r = match &now {
        Some(now) => {
            let mut past = r.clone();
            place(&mut past, now);
            past
        }
        None => PairRoute {
            width,
            gap,
            shrunk: true,
            ..r.clone()
        },
    };
    let plain = PairSettings {
        lookahead: false,
        ..*s
    };
    let trial = super::propose::aimed(copper, pcb, &trial_r, cursor, targets, &plain, true);
    let shorter = length(&trial.place) + 1.0 < length(&way);
    if !trial.places()
        || !through(&trial)
        || trial.place.len() < 2
        || (out.places() && through(out) && !shorter)
    {
        return None;
    }
    let first = trial.first?;
    let judged = PairRoute {
        pushed: trial.pushed.clone(),
        ..r.clone()
    };
    let at = tight((copper, pcb), &judged, first, &trial.place, true)?
        - room(r, (r.width, r.gap), (width, gap));
    if at > 0.0
        && let Some((on, ..)) = along(&trial.place, at)
        && let Some(cut) = ended(
            copper,
            pcb,
            r,
            s,
            (cursor, targets, n),
            (on, onward),
            // The Tracks end level where they are: the narrow stretch's Lead-ins close
            // the pitch past it.
            |ends, _| Some(ends.map(|p| vec![p])),
        )
    {
        return Some(cut);
    }
    let after = super::propose::within(copper, pcb, &trial_r, (cursor, targets), s, n + 2);
    if !after.places() {
        return None;
    }
    Some(match now {
        Some(now) => shown_on(now, &after),
        None => PairProposed {
            narrow: Some((width, gap)),
            ..after
        },
    })
}

/// The click that only ends the run where it is, the route going on from there `onward`.
fn narrowed_now(r: &PairRoute, onward: Onward) -> Option<PairProposed> {
    let tracks = r.tracks();
    let ends = [*tracks[0].last()?, *tracks[1].last()?];
    Some(PairProposed {
        first: r.first,
        end_lead_ins: Some(ends.map(|p| vec![p])),
        tracks: drawn_placed(r).map(|placed| PairTrack {
            placed,
            ..PairTrack::default()
        }),
        pushed: r.pushed.clone(),
        arcs: r.centre_arcs.clone(),
        vias: Some(PairVias {
            chains: ends.map(|p| Chain::stack(p, Vec::new())),
            layer: r.layer,
            width: onward.width,
            gap: onward.gap,
            stay: false,
            areas: r.areas.clone(),
            floor: r.floor,
            line: r.centre.last().copied(),
            shrunk: onward.shrunk,
        }),
        ..PairProposed::default()
    })
}

/// `out`, the click narrowed `r` would place toward `cursor`, widened again a little past
/// its tight spot, the route going on from there at the pair's values. `None` where `r`
/// isn't narrowed, or the pair at its values fits nowhere past the tight spot.
pub(super) fn widened(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    s: &PairSettings,
    (cursor, targets, n): (Point, Option<[Point; 2]>, usize),
    out: &PairProposed,
) -> Option<PairProposed> {
    if !r.shrunk || n >= MAX_EDGES || !out.places() || out.place.len() < 2 {
        return None;
    }
    let (width, gap) = sized_in(pcb, pcb.diff_pair(r.pair)?, r.layer, &r.areas, &r.sizing);
    let judged = PairRoute {
        width,
        gap,
        pushed: out.pushed.clone(),
        ..r.clone()
    };
    let first = out.first?;
    let mut path = out.place.clone();
    path.extend(out.look_ahead.iter().skip(1));
    let last = tight((copper, pcb), &judged, first, &path, false).unwrap_or(0.0);
    let room = room(r, (r.width, r.gap), (width, gap));
    let step = ((width + gap).0 - (r.width + r.gap).0) as f64 / 2.0;
    let mut at = last + room;
    // Clear of a corner by the room the change takes.
    for _ in 0..path.len() {
        let (_, before, after) = along(&path, at)?;
        if after < room {
            at += after + room;
        } else if before < room && before < at {
            at += room - before;
        } else {
            break;
        }
    }
    if at + room > length(&path) {
        return None;
    }
    let (wide, ..) = along(&path, at)?;
    let slant = if s.corner.straight() == CornerMode::Deg90 {
        0.0
    } else {
        step.ceil()
    };
    let on = Frame::new(wide.point(-slant, 0.0), wide.heading);
    let half = (width + gap).0 as f64 / 2.0;
    let side = if first == Side::Left { 1.0 } else { -1.0 };
    let onward = Onward {
        width,
        gap,
        shrunk: false,
    };
    ended(
        copper,
        pcb,
        r,
        s,
        (cursor, targets, n),
        (on, onward),
        |ends, run| {
            Some([0, 1].map(|net| {
                let side = if net == 0 { side } else { -side };
                let to = run.point(slant, side * half);
                rails::lead_in(ends[net], to, run.heading, s.corner, false)
            }))
        },
    )
}
