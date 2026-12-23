//! The pair's centreline as the body leaves it and as the Tracks are laid along it: the
//! arcs each rounded corner fits with room for both Tracks, and the jogs, near-straight
//! corners and placed points a move runs straight on through, taken out before the Tracks
//! are checked.

use super::*;
use crate::route::walk;

/// The centreline's arcs at the corners `arcs` rounds, fitted to its legs at the body's
/// width, the floor half of it.
pub(super) fn centre_fillets(
    r: &PairRoute,
    centre: &[Point],
    corners: &[ArcCorner],
) -> Vec<Fillet> {
    if corners.is_empty() {
        return Vec::new();
    }
    let want = arcs::recorded(corners, body::width(r));
    let floor = body::width(r).0 as f64 / 2.0;
    let half_pitch = r.pitch().0 as f64 / 2.0;
    // More than a micro-segment on each Track too: its arc ends round to the nanometre,
    // up to `rails::REACH` off, at either end of the straight.
    let micro = r.micro.0 as f64 + 2.0 * rails::REACH as f64;
    let mut fillets = arcs::fit(centre, &|i| want(centre[i]), r.micro, &mut |_, _| true);
    // Each pass only shrinks or drops arcs, and a dropped one leaves its neighbours less.
    loop {
        let next: Vec<Fillet> = fillets
            .iter()
            .filter_map(|&f| {
                let room = [(f.vertex - 1, f.from), (f.vertex + 1, f.to)].map(|(v, end)| {
                    let room = leg_room(centre, &fillets, f.vertex, v, half_pitch);
                    // The arc at the leg's far corner takes its own end of it.
                    let (other, met) = match fillets.iter().find(|g| g.vertex == v) {
                        Some(g) => {
                            let near = if v < f.vertex { g.to } else { g.from };
                            (start::distance(centre[v], near), near == end)
                        }
                        None => (0.0, false),
                    };
                    // What the two leave straight is none, or more than a micro-segment.
                    let left = room - other - start::distance(centre[f.vertex], end);
                    if !met && left > 0.5 && left <= micro {
                        room - other - micro - 1.0
                    } else {
                        room
                    }
                });
                tangent(centre, f, floor, room)
            })
            .collect();
        if next == fillets {
            return fillets;
        }
        fillets = next;
    }
}

/// How much of the leg from corner `at` to its neighbour `v` an arc at `at` may take,
/// for both Tracks to fit it: where `v` is a sharp corner, its mitre reaches along the leg
/// for one Track or the other by half the pitch times the tangent of half its turn.
pub(in crate::route) fn leg_room(
    centre: &[Point],
    fillets: &[Fillet],
    at: usize,
    v: usize,
    half_pitch: f64,
) -> f64 {
    let (a, b) = (centre[at], centre[v]);
    let length = ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64);
    let sharp = v > 0 && v + 1 < centre.len() && !fillets.iter().any(|f| f.vertex == v);
    let mitre = if sharp {
        arcs::turn(centre[v - 1], centre[v], centre[v + 1])
            .map_or(0.0, |theta| half_pitch * (theta.abs() / 2.0).tan())
    } else {
        0.0
    };
    length - mitre
}

/// `fillet` tangent to both its legs, taking no more of each than `room`. Where a leg runs
/// to the line's end, `arcs::fit` may end the arc short on it to keep a straight there,
/// and the arc then meets the other leg at a kink: it has no concentric arc beside it at
/// the pitch. Beside a sharp corner, the Tracks' mitre there needs some of the leg. Both
/// ends come in to the least, so the arc is tangent at a smaller radius; under `floor`
/// the corner stays sharp.
pub(in crate::route) fn tangent(
    centre: &[Point],
    fillet: Fillet,
    floor: f64,
    room: [f64; 2],
) -> Option<Fillet> {
    let v = centre[fillet.vertex];
    let along = |p: Point| ((p.x.0 - v.x.0) as f64).hypot((p.y.0 - v.y.0) as f64);
    let (d_in, d_out) = (along(fillet.from), along(fillet.to));
    let t = d_in.min(d_out).min(room[0]).min(room[1]);
    if (d_in - t).abs() <= 1.0 && (d_out - t).abs() <= 1.0 {
        return Some(fillet);
    }
    let half = (fillet.sweep.0.abs() as f64 / 2000.0).to_radians().tan();
    let radius = t / half;
    if radius.is_nan() || radius < floor {
        return None;
    }
    let toward = |p: Point, d: f64| {
        let k = t / d;
        Point::new(
            Nm(v.x.0 + ((p.x.0 - v.x.0) as f64 * k).round() as i64),
            Nm(v.y.0 + ((p.y.0 - v.y.0) as f64 * k).round() as i64),
        )
    };
    Some(Fillet {
        from: toward(fillet.from, d_in),
        to: toward(fillet.to, d_out),
        radius: Nm(radius.round() as i64),
        ..fillet
    })
}

/// `centre` with each corner from point `from` on that stands within a nanometre of the
/// straight line between its neighbours taken out (the last point stays). Such a corner
/// turns the run by next to nothing, yet each Track mitres it at its own place along the
/// run, so the two Tracks' pieces there are a hair askew to each other and off the gap.
pub(in crate::route) fn straighten(centre: &mut Vec<Point>, from: usize) {
    let mut i = from.max(1);
    while i + 1 < centre.len() {
        if straight(centre[i - 1], centre[i], centre[i + 1]) {
            centre.remove(i);
        } else {
            i += 1;
        }
    }
}

/// `centre` with its pieces from point `from` on at exactly 0°, 45° or 90°, where each is
/// within the walk's rounding of it (a piece round a hull may run a nanometre or two askew,
/// [`walk::direction`]). The points up to `from` and the last stay, and each corner between
/// moves by as little. Beside an askew piece the Tracks' own rounding comes on top of the
/// nanometre it is out by, and the gap is then more than one off. `centre` stays as it is
/// where a piece runs at any other angle, or no whole-nanometre corners do.
pub(in crate::route) fn even(centre: &mut [Point], from: usize) {
    let n = centre.len();
    if n < from + 3 {
        return;
    }
    let exact = |w: &[Point]| rails::octilinear(delta(w[0], w[1]));
    if centre[from..].windows(2).all(exact) {
        return;
    }
    let way = |i: usize| walk::direction(centre[i], centre[i + 1]).map(|(d, _)| walk::STEPS[d]);
    let Some(ways) = (from..n - 1).map(way).collect::<Option<Vec<_>>>() else {
        return;
    };
    // Where the line from `p` along `u` crosses the one through `q` along `v`, ahead of `p`.
    let crossing = |p: Point, u: (i64, i64), q: Point, v: (i64, i64)| -> Option<Point> {
        let det = u.0 * v.1 - u.1 * v.0;
        let (dx, dy) = delta(p, q);
        let steps = dx * v.1 - dy * v.0;
        (det != 0 && steps % det == 0 && steps / det > 0).then(|| {
            let t = steps / det;
            Point::new(Nm(p.x.0 + u.0 * t), Nm(p.y.0 + u.1 * t))
        })
    };
    let mut out = vec![centre[from]];
    for i in from + 1..n - 1 {
        let (u, v) = (ways[i - 1 - from], ways[i - from]);
        let p = out[out.len() - 1];
        // The next piece's line, by its near end, or by its far one where the two lines cross
        // half a nanometre off; the last one's by the end that stays.
        let through = [centre[i], centre[i + 1]];
        let through = if i + 2 == n {
            &through[1..]
        } else {
            &through[..]
        };
        let near = |c: &Point| {
            let (dx, dy) = delta(*c, centre[i]);
            dx.abs().max(dy.abs()) <= EVEN
        };
        let Some(c) = (through.iter())
            .filter_map(|&q| crossing(p, u, q, v))
            .find(near)
        else {
            return;
        };
        out.push(c);
    }
    out.push(centre[n - 1]);
    if out.windows(2).all(exact) {
        centre[from..].copy_from_slice(&out);
    }
}

/// How far, in nm each way, [`even`] may move a corner.
const EVEN: i64 = 6;

/// `path` on from the last of `placed` where it runs from the first of `placed` straight
/// on through the rest along its first piece, else `None`.
pub(in crate::route) fn straight_on(placed: &[Point], path: &[Point]) -> Option<Vec<Point>> {
    let (&from, &last) = (placed.first()?, placed.last()?);
    if path.len() < 2 || path[0] != from {
        return None;
    }
    let to = path[1];
    let on = |p: Point| p == to || straight(from, p, to);
    let along = |p: Point| {
        let (dx, dy) = ((to.x.0 - from.x.0) as f64, (to.y.0 - from.y.0) as f64);
        (p.x.0 - from.x.0) as f64 * dx + (p.y.0 - from.y.0) as f64 * dy
    };
    let ordered = placed[1..].windows(2).all(|w| along(w[0]) < along(w[1]));
    if !(placed[1..].iter().all(|&p| on(p)) && ordered) {
        return None;
    }
    let mut rest = vec![last];
    rest.extend(path[1..].iter().copied().filter(|&p| p != last));
    Some(rest)
}

/// Whether `b` lies within 1 nm of the line from `a` to `c`, strictly between them.
pub(in crate::route) fn straight(a: Point, b: Point, c: Point) -> bool {
    let (ux, uy) = ((c.x.0 - a.x.0) as f64, (c.y.0 - a.y.0) as f64);
    let (vx, vy) = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
    let length = ux.hypot(uy);
    let along = (vx * ux + vy * uy) / length;
    let aside = (ux * vy - uy * vx).abs() / length;
    length > 0.0 && along > 0.0 && along < length && aside <= 1.0
}

/// How far beside each other two parallel pieces of the centreline may run, one after a
/// jog from the other, before the jog is taken out ([`unjog`]): the coupled gap's slack
/// over the gap. `None` in `any`, which turns in one straight piece and makes no jogs.
pub(super) fn jog_slack(pcb: &PcbDocument, r: &PairRoute, corner: CornerMode) -> Option<f64> {
    let pair = pcb.diff_pair(r.pair)?;
    (corner != CornerMode::Any)
        .then(|| coupling::window(pcb, pair, r.place()).1 - coupling::SLACK - r.gap.0 as f64)
}

/// The most moves [`unjog`] makes for each point of the centreline before it goes through
/// the rest once.
const MOVES: usize = 8;

/// `centre` with each jog of `slack` or less taken out, from point `fixed` on (the points
/// before it are placed; with `end_fixed` the last stays too, and in Any Angle, `any`, the
/// last is not brought onto a line it lies just beside). A jog that small leaves
/// a stretch off the gap: the two Tracks step aside a pitch apart along the run, and
/// between their steps they are still beside each other, the jog further apart. A larger
/// jog leaves them apart there, as at any corner. Where a piece runs on in the direction
/// of the piece two before it, beside its line by no more than `slack`, it is moved onto
/// that line; its far end moves along the piece after, which keeps its direction, or,
/// as the last point, onto the line. A point the run goes straight on through (where
/// the body stopped short in `stop`) is no corner, and goes first: the piece after a jog
/// is the one that turns. Returns the first placed point a jog to the end Lead-ins moved,
/// if any: a placed point the route now runs straight through and that goes is no move.
///
/// Points are whole nanometres, so a piece can stay a fraction of one beside its line
/// however often it is moved there. A move that changes nothing goes on to the next piece,
/// and after [`MOVES`] moves a point each does, so it always ends.
pub(super) fn unjog(
    centre: &mut Vec<Point>,
    fixed: usize,
    (end_fixed, any): (bool, bool),
    slack: f64,
) -> Option<usize> {
    let from = fixed.saturating_sub(1).min(centre.len());
    let tail = simplify(&centre[from..]);
    centre.truncate(from);
    centre.extend(tail);
    let mut moved: Option<usize> = None;
    let xy = |p: Point| (p.x.0 as f64, p.y.0 as f64);
    let whole = |x: f64, y: f64| Point::new(Nm(x.round() as i64), Nm(y.round() as i64));
    let mut j = fixed.max(2);
    let mut moves = MOVES * centre.len();
    // Where to go on from after a move of what was `was`: from the run's end again.
    let mut next = |centre: &[Point], was: &[Point], j: usize| {
        moves = moves.saturating_sub(1);
        if moves == 0 || centre == was {
            j + 1
        } else {
            fixed.max(2)
        }
    };
    while j + 1 < centre.len() {
        let last = j + 2 == centre.len();
        let (a, b) = (xy(centre[j - 2]), xy(centre[j - 1]));
        let (c, e) = (xy(centre[j]), xy(centre[j + 1]));
        let length = (b.0 - a.0).hypot(b.1 - a.1);
        if last && end_fixed {
            // The last piece runs to the end Lead-ins and stays: the piece two before it
            // moves onto its line instead, placed or not (a click just beside the line the
            // end Lead-ins fix), but never the run's start.
            if j >= 3
                && same_direction(
                    delta(centre[j - 2], centre[j - 1]),
                    delta(centre[j], centre[j + 1]),
                )
                && let Some((start, end)) = onto(xy(centre[j - 3]), a, b, c, e, slack)
            {
                let was = centre.clone();
                centre[j - 2] = whole(start.0, start.1);
                centre[j - 1] = whole(end.0, end.1);
                if j - 2 < fixed {
                    moved = Some(moved.map_or(j - 2, |m| m.min(j - 2)));
                }
                let from = (j - 3).min(fixed.saturating_sub(1));
                let tail = simplify(&centre[from..]);
                centre.truncate(from);
                centre.extend(tail);
                j = next(centre, &was, j);
                continue;
            }
            j += 1;
            continue;
        }
        if length == 0.0
            || !same_direction(
                delta(centre[j - 2], centre[j - 1]),
                delta(centre[j], centre[j + 1]),
            )
        {
            j += 1;
            continue;
        }
        let d = ((b.0 - a.0) / length, (b.1 - a.1) / length);
        let aside = (c.0 - a.0) * -d.1 + (c.1 - a.1) * d.0;
        if aside == 0.0 || aside.abs() > slack {
            j += 1;
            continue;
        }
        // Back onto the line, square across it.
        let (nx, ny) = (d.1 * aside, -d.0 * aside);
        let far = if last {
            Some(whole(e.0 + nx, e.1 + ny))
        } else {
            // Along the next piece, as far as takes it `aside` back across the line.
            let f = xy(centre[j + 2]);
            let (ux, uy) = (f.0 - e.0, f.1 - e.1);
            let across = ux * -d.1 + uy * d.0;
            (across.abs() > 1e-9).then(|| {
                let t = -aside / across;
                whole(e.0 + ux * t, e.1 + uy * t)
            })
        };
        let Some(far) = far else {
            j += 1;
            continue;
        };
        let was = centre.clone();
        centre[j] = whole(c.0 + nx, c.1 + ny);
        centre[j + 1] = far;
        // Straightened from the run's end on; what is placed keeps its points.
        let from = fixed.saturating_sub(1);
        let tail = simplify(&centre[from..]);
        centre.truncate(from);
        centre.extend(tail);
        j = next(centre, &was, j);
    }
    // The last point just beside the line of the piece before the last turn, at its end or
    // ahead along it: onto it, so the run ends on its line, not a turn too short for both
    // Tracks.
    let n = centre.len();
    if end_fixed || any || n < 3 || n - 1 < fixed.max(1) {
        return moved;
    }
    let (a, b, e) = (xy(centre[n - 3]), xy(centre[n - 2]), xy(centre[n - 1]));
    let length = (b.0 - a.0).hypot(b.1 - a.1);
    if length == 0.0 {
        return moved;
    }
    let d = ((b.0 - a.0) / length, (b.1 - a.1) / length);
    let ahead = (e.0 - b.0) * d.0 + (e.1 - b.1) * d.1;
    let aside = (e.0 - a.0) * -d.1 + (e.1 - a.1) * d.0;
    if ahead >= 0.0 && aside != 0.0 && aside.abs() <= slack {
        centre[n - 1] = whole(b.0 + d.0 * ahead, b.1 + d.1 * ahead);
        let from = fixed.saturating_sub(1).min(n - 2);
        let tail = simplify(&centre[from..]);
        centre.truncate(from);
        centre.extend(tail);
    }
    moved
}

/// The piece `a`-`b` moved onto the line of the parallel piece `c`-`e` when it lies beside
/// it by no more than `slack`: `b` square across, `a` along the line of the piece from
/// `before` to it, as far as takes it across. `None` when it is on the line already, too
/// far beside it, or the piece before can't take it there.
pub(super) fn onto(
    before: (f64, f64),
    a: (f64, f64),
    b: (f64, f64),
    c: (f64, f64),
    e: (f64, f64),
    slack: f64,
) -> Option<((f64, f64), (f64, f64))> {
    let length = (e.0 - c.0).hypot(e.1 - c.1);
    if length == 0.0 {
        return None;
    }
    let normal = (-(e.1 - c.1) / length, (e.0 - c.0) / length);
    let aside = |p: (f64, f64)| (p.0 - c.0) * normal.0 + (p.1 - c.1) * normal.1;
    let off = aside(b);
    if off == 0.0 || off.abs() > slack {
        return None;
    }
    let u = (before.0 - a.0, before.1 - a.1);
    let across = u.0 * normal.0 + u.1 * normal.1;
    if across.abs() <= 1e-9 {
        return None;
    }
    // Back towards `before` or on past `a`, short of `before` and keeping the piece's way.
    let t = -aside(a) / across;
    let start = (a.0 + u.0 * t, a.1 + u.1 * t);
    let end = (b.0 - normal.0 * off, b.1 - normal.1 * off);
    let way = (end.0 - start.0) * (b.0 - a.0) + (end.1 - start.1) * (b.1 - a.1);
    (t < 1.0 && way > 0.0).then_some((start, end))
}
