//! How a Bundle's Tracks gather from their starts into the run, and from the run onto
//! their targets.
//!
//! - **Order.** Looking along the run, the Tracks lie across it in the order their starts
//!   lie across it, so no two Lead-ins cross ([`order`]). Starts in a line along the run
//!   (the rows of a two-row connector, seen end on) tie; the nearer one, further along
//!   the run, goes on the inside, towards the Bundle's middle.
//! - **Offsets.** Each Track's centre lies off the centreline by the widths and gaps
//!   between it and the Bundle's edge, the whole Bundle centred on the centreline
//!   ([`offsets`]).
//! - **Lead-ins.** The run starts square across where every Lead-in can reach it, in the
//!   middle of the starts (past an edge, on along the centreline its points were laid
//!   about). Each Lead-in takes the Corner mode's turn-first or
//!   straight-first shape (`pair::rails::lead_in`), as a pair's do, or runs out along the
//!   run first and then turns ([`out_first`]); from the middle out, each takes the first
//!   that keeps apart from those inside it, so the outer ones turn further on. A start
//!   none of whose Lead-ins keeps clear of the board, as far on as the run may begin,
//!   can't reach the Bundle; it is left out and the rest gather again ([`gather`]).

use reda_model::geom::{Nm, Point};

use super::super::CornerMode;
use super::super::pair::rails::{self, FURTHER, lead_in, octilinear, shapes, unit};

/// How far apart across the run, in nm, two starts may lie and still count as one in a
/// line along it.
const TIE: f64 = 1_000.0;

/// Where the starts lie in the run's frame: along `heading` from `origin`, and across it
/// to the left.
fn frame(origin: Point, heading: (i64, i64), p: Point) -> (f64, f64) {
    let (hx, hy) = (heading.0 as f64, heading.1 as f64);
    let len = hx.hypot(hy);
    let (ux, uy) = (hx / len, hy / len);
    let (x, y) = ((p.x.0 - origin.x.0) as f64, (p.y.0 - origin.y.0) as f64);
    (x * ux + y * uy, -x * uy + y * ux)
}

/// The order of `starts` across a run heading `heading`, left first: by where each lies
/// across the run; starts in a line along it (within [`TIE`]) nearer one on the inside.
pub fn order(starts: &[Point], heading: (i64, i64)) -> Vec<usize> {
    if starts.is_empty() {
        return Vec::new();
    }
    let at: Vec<(f64, f64)> = starts
        .iter()
        .map(|&p| frame(starts[0], heading, p))
        .collect();
    let (lo, hi) = at.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &(_, v)| {
        (lo.min(v), hi.max(v))
    });
    let middle = (lo + hi) / 2.0;
    let mut by: Vec<usize> = (0..starts.len()).collect();
    by.sort_by(|&a, &b| at[b].1.total_cmp(&at[a].1).then(a.cmp(&b)));
    // Lines of starts along the run, each ordered nearer one inside.
    let mut out = Vec::with_capacity(by.len());
    let mut i = 0;
    while i < by.len() {
        let mut j = i + 1;
        while j < by.len() && at[by[j - 1]].1 - at[by[j]].1 <= TIE {
            j += 1;
        }
        let mut line = by[i..j].to_vec();
        let left = at[line[0]].1 >= middle;
        line.sort_by(|&a, &b| {
            let (ua, ub) = (at[a].0, at[b].0);
            let nearer_last = if left {
                ua.total_cmp(&ub)
            } else {
                ub.total_cmp(&ua)
            };
            nearer_last.then(a.cmp(&b))
        });
        out.extend(line);
        i = j;
    }
    out
}

/// Each Track's offset from the centreline (nm, to the left), by its place in `order`
/// (Track indices, left first): `widths` per Track, `gaps` between neighbours in the
/// order. The Bundle is centred on the centreline; where that puts every Track half a
/// nanometre off the whole one, all move by the half, so that offsets stay whole and a
/// Track's corners round once.
pub fn offsets(order: &[usize], widths: &[Nm], gaps: &[Nm]) -> Vec<f64> {
    let mut lefts = Vec::with_capacity(order.len());
    let mut edge = 0i64;
    for (place, &t) in order.iter().enumerate() {
        lefts.push(edge);
        edge += widths[t].0 + gaps.get(place).map_or(0, |g| g.0);
    }
    let total = edge - gaps.get(order.len().saturating_sub(1)).map_or(0, |g| g.0);
    // Twice each offset: the Bundle's whole width less twice the left edge and the width.
    let twice: Vec<i64> = order
        .iter()
        .zip(&lefts)
        .map(|(&t, &left)| total - 2 * left - widths[t].0)
        .collect();
    let shift = twice.first().map_or(0, |d| d.rem_euclid(2));
    twice.iter().map(|d| (d - shift) as f64 / 2.0).collect()
}

/// Whether two Tracks' Lead-ins keep their clearance from each other: `(a, a's path,
/// b, b's path)`.
pub(crate) type Apart<'a> = dyn Fn(usize, &[Point], usize, &[Point]) -> bool + 'a;

/// One way a Bundle's Tracks gather.
#[derive(Clone, Debug, PartialEq)]
pub struct Gathering {
    /// The Tracks left to right across the run, by index.
    pub order: Vec<usize>,
    /// Each Track's offset from the centreline, by index (0 for one left out).
    pub offsets: Vec<f64>,
    /// Where the run's centreline starts.
    pub centre: Point,
    /// Each Track's Lead-in, from its start to its first point on the run, by index
    /// (empty for one left out).
    pub paths: Vec<Vec<Point>>,
}

impl Gathering {
    /// The Lead-ins' length, in nm.
    pub fn length(&self) -> f64 {
        self.paths.iter().map(|p| rails::length(p)).sum()
    }
}

/// How the Tracks lie across the run.
pub enum Layout<'a> {
    /// In the order their starts lie, each gap given by `gap(a, b)` for Tracks `a` and
    /// `b` side by side, each Track `widths[i]` wide.
    Free {
        widths: &'a [Nm],
        gap: &'a dyn Fn(usize, usize) -> Nm,
    },
    /// In `order` at `offsets` (by index), as a run placed so far has them; the starts
    /// must lie across the run in that order. `laid`: the starts are a stretch's points
    /// at a Rule Area's edge or a tight spot, laid at offsets about the centreline, which
    /// the run goes on along: its outer Tracks as far in from the outer starts on each
    /// side, so that where the outer Tracks' widths differ it lies off the starts' middle,
    /// and starts laid at `offsets` lie exactly on their lanes. With `through`, the run
    /// lies on the line through that point, not in the starts' middle.
    Fixed {
        order: &'a [usize],
        offsets: &'a [f64],
        laid: bool,
        through: Option<Point>,
    },
    /// As `Fixed`, from starts that need not lie across the run in that order: a Layer
    /// change's Vias, set out square across the way the run came, going on another way.
    /// The run may also lie to either side of them, nearest the middle first, as far as
    /// puts every Track `room` past the farthest start; the Lead-ins keeping apart says
    /// which way the Tracks nest. Of the places whose Lead-ins fit, the first that `goes`
    /// on to where the run is going is taken, else the first. With `through`, the run lies
    /// on the line through that point instead: in Any Angle a run goes straight on to its
    /// click, so one moved aside would pass it.
    Aside {
        order: &'a [usize],
        offsets: &'a [f64],
        room: f64,
        through: Option<Point>,
        goes: &'a dyn Fn(&Gathering) -> bool,
    },
    /// As `Fixed`, onto a run laid already: it starts at `centre`, and each Track's
    /// Lead-in ends on `joints` (by index), where that Track of the run ends. The Lead-ins
    /// then meet the Tracks exactly where they keep their clearance from each other.
    Joined {
        order: &'a [usize],
        offsets: &'a [f64],
        centre: Point,
        joints: &'a [Point],
    },
}

/// What [`gather`] found.
#[derive(Clone, Debug, Default)]
pub struct Gathered {
    /// The shortest way that keeps the rules, if any.
    pub fits: Option<Gathering>,
    /// The shortest way, to show where none fits.
    pub shortest: Option<Gathering>,
    /// The Tracks whose Lead-in can't reach the run at all, left out of both.
    pub left_out: Vec<usize>,
}

/// The ways `starts` (by Track index; `None` for a Track not gathered here) gather into a
/// run that leaves in `heading`, laid out by `layout`. `clear(t, path)` says whether Track
/// `t`'s Lead-in keeps clear of the board, and `apart(a, pa, b, pb)` whether two Tracks'
/// Lead-ins keep their clearance from each other. In a `Free` layout a Track none of whose
/// Lead-ins is clear is left out, and the rest gather again. A Track no more than `micro`,
/// a micro-segment, beside its lane may also go straight to it.
pub fn gather(
    starts: &[Option<Point>],
    heading: (i64, i64),
    (corner, micro): (CornerMode, Nm),
    layout: &Layout<'_>,
    clear: &dyn Fn(usize, &[Point]) -> bool,
    apart: &Apart<'_>,
) -> Gathered {
    let corner = corner.straight();
    let mut out = Gathered::default();
    if heading == (0, 0) {
        return out;
    }
    let mut left_out: Vec<usize> = Vec::new();
    loop {
        let tracks: Vec<usize> = (0..starts.len())
            .filter(|&t| starts[t].is_some() && !left_out.contains(&t))
            .collect();
        if tracks.len() < 2 {
            out.left_out = left_out;
            out.shortest = None;
            return out;
        }
        let points: Vec<Point> = tracks
            .iter()
            .map(|&t| starts[t].expect("a start"))
            .collect();
        let (order, offsets): (Vec<usize>, Vec<f64>) = match layout {
            Layout::Free { widths, gap } => {
                let order: Vec<usize> = self::order(&points, heading)
                    .into_iter()
                    .map(|i| tracks[i])
                    .collect();
                let gaps: Vec<Nm> = order.windows(2).map(|w| gap(w[0], w[1])).collect();
                let placed = self::offsets(&order, widths, &gaps);
                let mut offsets = vec![0.0; starts.len()];
                for (&t, o) in order.iter().zip(placed) {
                    offsets[t] = o;
                }
                (order, offsets)
            }
            Layout::Fixed { order, offsets, .. } | Layout::Joined { order, offsets, .. } => {
                let order: Vec<usize> = order
                    .iter()
                    .copied()
                    .filter(|t| tracks.contains(t))
                    .collect();
                // The starts must lie across the run in the order given.
                let across: Vec<f64> = order
                    .iter()
                    .map(|&t| frame(points[0], heading, starts[t].expect("a start")).1)
                    .collect();
                if across.windows(2).any(|w| w[1] > w[0] + TIE) {
                    return out;
                }
                (order, offsets.to_vec())
            }
            Layout::Aside { order, offsets, .. } => {
                let order: Vec<usize> = order
                    .iter()
                    .copied()
                    .filter(|t| tracks.contains(t))
                    .collect();
                (order, offsets.to_vec())
            }
        };
        let joined = match layout {
            Layout::Joined { centre, joints, .. } => Some((*centre, *joints)),
            _ => None,
        };
        let aside = match layout {
            Layout::Aside { room, .. } => Some(*room),
            _ => None,
        };
        let laid = matches!(layout, Layout::Fixed { laid: true, .. });
        let through = match layout {
            Layout::Fixed { through, .. } | Layout::Aside { through, .. } => *through,
            _ => None,
        };
        let tried = attempts(
            starts,
            heading,
            corner,
            (&order, &offsets),
            (joined, aside, (laid, through), micro.0 as f64),
        );
        out.shortest = tried.first().map(|(g, _)| g.clone());
        // Which Tracks have a clear Lead-in in any attempt.
        let mut reach = vec![false; starts.len()];
        let mut best: Option<Gathering> = None;
        let mut fitting: Option<Gathering> = None;
        for (g, options) in &tried {
            let mut clear_options: Vec<Vec<Vec<Point>>> = vec![Vec::new(); starts.len()];
            for &t in &order {
                for path in &options[t] {
                    if clear(t, path) {
                        reach[t] = true;
                        clear_options[t].push(path.clone());
                    }
                }
            }
            if order.iter().any(|&t| clear_options[t].is_empty()) {
                continue;
            }
            if let Some(paths) = pick(&order, &clear_options, apart) {
                let found = Gathering { paths, ..g.clone() };
                if let Layout::Aside { goes, .. } = layout
                    && !goes(&found)
                {
                    fitting.get_or_insert(found);
                    continue;
                }
                if best.as_ref().is_none_or(|b| found.length() < b.length()) {
                    best = Some(found);
                }
                break;
            }
        }
        if let Some(best) = best.or(fitting) {
            out.fits = Some(best);
            out.left_out = left_out;
            return out;
        }
        let none: Vec<usize> = order.iter().copied().filter(|&t| !reach[t]).collect();
        if none.is_empty() || !matches!(layout, Layout::Free { .. }) {
            out.left_out = left_out;
            return out;
        }
        left_out.extend(none);
    }
}

/// Lead-ins for every Track in `order` that keep apart from each other: every Track the
/// same shape first, then each in turn the first of its shapes that keeps apart from
/// those before it.
fn pick(
    order: &[usize],
    options: &[Vec<Vec<Point>>],
    apart: &Apart<'_>,
) -> Option<Vec<Vec<Point>>> {
    let fits = |chosen: &[(usize, &Vec<Point>)], t: usize, p: &[Point]| {
        chosen.iter().all(|&(u, q)| apart(t, p, u, q))
    };
    // From the middle out: a Track further out turns further on than the ones inside it.
    let mut by: Vec<usize> = order.to_vec();
    let middle = (order.len() as f64 - 1.0) / 2.0;
    let place = |t: usize| order.iter().position(|&o| o == t).unwrap_or(0) as f64;
    by.sort_by(|&a, &b| {
        (place(a) - middle)
            .abs()
            .total_cmp(&(place(b) - middle).abs())
    });
    let order = &by[..];
    let most = order.iter().map(|&t| options[t].len()).max().unwrap_or(0);
    let mut tries: Vec<Vec<usize>> = (0..most).map(|k| vec![k; options.len()]).collect();
    tries.push(Vec::new());
    for uniform in tries {
        let mut chosen: Vec<(usize, &Vec<Point>)> = Vec::new();
        for &t in order {
            let candidates: Vec<&Vec<Point>> = match uniform.get(t) {
                Some(&k) => options[t]
                    .get(k)
                    .or(options[t].first())
                    .into_iter()
                    .collect(),
                None => options[t].iter().collect(),
            };
            let Some(p) = candidates.into_iter().find(|p| fits(&chosen, t, p)) else {
                break;
            };
            chosen.push((t, p));
        }
        if chosen.len() == order.len() {
            let mut paths = vec![Vec::new(); options.len()];
            for (t, p) in chosen {
                paths[t] = p.clone();
            }
            return Some(paths);
        }
    }
    None
}

/// The run's start and each Track's Lead-in shapes, for each place the run may begin,
/// nearest first: the first where every Lead-in reaches it, then up to [`FURTHER`]
/// widest pitches on. With `joined` (the run's start and each Track's joint, by index),
/// only there. With `aside` (a room, [`Layout::Aside`]), also with the run moved across
/// by half a pitch at a time to either side, the least moved first, until every Track
/// lies that room past the farthest start. With `laid` ([`Layout::Fixed`]), the run
/// centred so that starts at `offsets` lie on their lanes, and `through` the point whose
/// line it lies on. A Track within `micro` nm of its
/// lane may slant straight onto it.
#[allow(clippy::type_complexity)]
fn attempts(
    starts: &[Option<Point>],
    heading: (i64, i64),
    corner: CornerMode,
    (order, offsets): (&[usize], &[f64]),
    (joined, aside, (laid, through), micro): (
        Option<(Point, &[Point])>,
        Option<f64>,
        (bool, Option<Point>),
        f64,
    ),
) -> Vec<(Gathering, Vec<Vec<Vec<Point>>>)> {
    let first = starts[order[0]].expect("a start");
    let at: Vec<(usize, (f64, f64))> = order
        .iter()
        .map(|&t| (t, frame(first, heading, starts[t].expect("a start"))))
        .collect();
    let (lo, hi) = at
        .iter()
        .fold((f64::MAX, f64::MIN), |(lo, hi), &(_, (_, v))| {
            (lo.min(v), hi.max(v))
        });
    let (low, high) = order.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &t| {
        (lo.min(offsets[t]), hi.max(offsets[t]))
    });
    let pitch = order
        .windows(2)
        .map(|w| (offsets[w[0]] - offsets[w[1]]).abs())
        .fold(0.0f64, f64::max);
    let mut shifts = vec![0.0];
    if let Some(room) = aside.filter(|_| through.is_none()) {
        let far = (hi - lo) / 2.0 + (high - low) / 2.0 + room;
        let step = (pitch / 2.0).round().max(1.0);
        let mut k = 1.0;
        while (k - 1.0) * step < far {
            shifts.extend([k * step, -k * step]);
            k += 1.0;
        }
    }
    let (hx, hy) = (heading.0 as f64, heading.1 as f64);
    let len = hx.hypot(hy);
    let (ux, uy) = (hx / len, hy / len);
    let lane_offsets: Vec<f64> = order.iter().map(|&t| offsets[t]).collect();
    let mut out: Vec<(Gathering, Vec<Vec<Vec<Point>>>)> = Vec::new();
    for shift in shifts {
        // Laid starts: their outer Tracks as far in from the outer starts on each side.
        let lanes_off = if laid {
            ((low + high) / 2.0).round()
        } else {
            0.0
        };
        let middle = match through {
            Some(p) => frame(first, heading, p).1,
            None => (lo + hi) / 2.0 - lanes_off + shift,
        };
        // How far along the run must begin for each Lead-in to fit.
        let reach = at
            .iter()
            .map(|&(t, (u, v))| {
                let across = (middle + offsets[t] - v).abs();
                u + if corner == CornerMode::Deg90 {
                    0.0
                } else {
                    across
                }
            })
            .fold(0.0f64, f64::max);
        // The middle of the starts across the run, level with the first.
        let base = Point::new(
            Nm((first.x.0 as f64 - uy * middle).round() as i64),
            Nm((first.y.0 as f64 + ux * middle).round() as i64),
        );
        // A Bundle staggers its Lead-ins' turns up to a pitch a Track: room for them all.
        let mut reaches: Vec<f64> = (0..=FURTHER.max(order.len() as i64 + 1))
            .map(|further| reach + further as f64 * pitch)
            .collect();
        // Beside a Layer change's Vias, but in the 90° modes, last, the run may also begin
        // as soon as Lead-ins squared out across reach it, a pitch at a time on: room for
        // the run's first corner where the next click is near.
        if aside.is_some() && corner != CornerMode::Deg90 {
            let square = at.iter().map(|&(_, (u, _))| u).fold(0.0f64, f64::max);
            reaches.extend(
                (0..)
                    .map(|k| square + k as f64 * pitch)
                    .take_while(|&r| r < reach),
            );
        }
        for reach in reaches {
            let (centre, joints): (Point, Vec<Point>) = match joined {
                Some((centre, joints)) => (centre, order.iter().map(|&t| joints[t]).collect()),
                None => {
                    let centre = if octilinear(heading) {
                        let step = unit(heading);
                        let per = (step.0 as f64).hypot(step.1 as f64);
                        let k = (reach / per).ceil() as i64;
                        Point::new(Nm(base.x.0 + step.0 * k), Nm(base.y.0 + step.1 * k))
                    } else {
                        Point::new(
                            Nm((base.x.0 as f64 + ux * reach).round() as i64),
                            Nm((base.y.0 as f64 + uy * reach).round() as i64),
                        )
                    };
                    // Laid as the run's lanes are, so that a mirror or a turn keeps them.
                    let mut by_track = vec![0.0; starts.len()];
                    for (&t, &o) in order.iter().zip(&lane_offsets) {
                        by_track[t] = o;
                    }
                    let joints = super::lanes(&[centre], heading, order, &by_track);
                    (centre, order.iter().map(|&t| joints[t][0]).collect())
                }
            };
            let mut options: Vec<Vec<Vec<Point>>> = vec![Vec::new(); starts.len()];
            let mut paths: Vec<Vec<Point>> = vec![Vec::new(); starts.len()];
            for (place, &t) in order.iter().enumerate() {
                let start = starts[t].expect("a start");
                let joint = joints[place];
                // Earliest turn first: turning at once, then a pitch further on at a time,
                // then at the run.
                let shaped = |turn_first: bool| lead_in(start, joint, heading, corner, turn_first);
                let ways = shapes(corner)
                    .iter()
                    .filter(|&&first| first)
                    .map(|&first| Some(shaped(first)))
                    .chain(
                        (1..=order.len())
                            .map(|k| out_first(start, joint, heading, corner, k as f64 * pitch)),
                    )
                    .chain(
                        shapes(corner)
                            .iter()
                            .filter(|&&first| !first)
                            .map(|&first| Some(shaped(first))),
                    )
                    // Beside a Layer change's Vias in a line along the run, a diagonal
                    // from one passes its neighbour's land: square out across, then on.
                    .chain(
                        (aside.is_some() && corner == CornerMode::Deg45)
                            .then(|| Some(lead_in(start, joint, heading, CornerMode::Deg90, true))),
                    )
                    // The same in Any Angle, where the other shapes go straight to the run:
                    // out to the lane at 45° to the run or square to it, then on along it.
                    .chain(
                        [1.0, 0.0]
                            .into_iter()
                            .filter(|_| aside.is_some() && corner == CornerMode::Any)
                            .map(|slope| out_across(start, joint, heading, slope)),
                    )
                    // And back first, a pitch further at a time, then across and on: round
                    // behind another Net's Via that stands between it and its lane.
                    .chain(
                        (1..=order.len())
                            .filter(|_| aside.is_some() && corner == CornerMode::Any)
                            .map(|k| round_behind(start, joint, heading, k as f64 * pitch)),
                    )
                    // Nearly on its lane already, it has no step across longer than a
                    // micro-segment: straight to it, slanted by next to nothing.
                    .chain({
                        let across = frame(start, heading, joint).1.abs();
                        (across > 0.0 && across <= micro).then(|| Some(vec![start, joint]))
                    });
                for path in ways.flatten() {
                    if !options[t].contains(&path) {
                        options[t].push(path);
                    }
                }
                paths[t] = options[t][0].clone();
            }
            let g = Gathering {
                order: order.to_vec(),
                offsets: offsets.to_vec(),
                centre,
                paths,
            };
            if out.iter().all(|(o, _)| o.centre != centre) {
                out.push((g, options));
            }
            if joined.is_some() {
                break;
            }
        }
    }
    out
}

/// The Lead-in from `start` that goes straight out to its lane, which it meets `slope`
/// times as far on along `heading` as it lies across, and on along the lane to `joint`.
/// `None` where it would meet the lane past `joint`, or is on it.
fn out_across(start: Point, joint: Point, heading: (i64, i64), slope: f64) -> Option<Vec<Point>> {
    let (along, across) = frame(start, heading, joint);
    let back = along - slope * across.abs();
    (back >= 1.0 && across.abs() >= 1.0)
        .then(|| vec![start, along_by(joint, heading, -back), joint])
}

/// The Lead-in from `start` that first goes `back` nm against `heading`, then square across
/// to its lane and along that to `joint`. `None` where it is on the lane, or `joint` lies
/// behind it.
fn round_behind(start: Point, joint: Point, heading: (i64, i64), back: f64) -> Option<Vec<Point>> {
    let (along, across) = frame(start, heading, joint);
    (along >= 0.0 && across.abs() >= 1.0).then(|| {
        vec![
            start,
            along_by(start, heading, -back),
            along_by(joint, heading, -(along + back)),
            joint,
        ]
    })
}

/// The point `by` nm on along `heading` from `p`.
fn along_by(p: Point, heading: (i64, i64), by: f64) -> Point {
    let (hx, hy) = (heading.0 as f64, heading.1 as f64);
    let k = by / hx.hypot(hy);
    Point::new(
        Nm((p.x.0 as f64 + hx * k).round() as i64),
        Nm((p.y.0 as f64 + hy * k).round() as i64),
    )
}

/// The Lead-in from `start` that first runs `out` nm along `heading`, then turns across
/// onto its Track and along it to `joint` (in Any Angle straight to it): Lead-ins from a
/// row of starts wider than the Bundle each turn a little further on than the one inside
/// them, so that their legs across keep their spacing. `None` where the turn doesn't fit
/// before `joint` or the Lead-in would be at an angle the Corner mode doesn't take.
fn out_first(
    start: Point,
    joint: Point,
    heading: (i64, i64),
    corner: CornerMode,
    out: f64,
) -> Option<Vec<Point>> {
    if !octilinear(heading) {
        return None;
    }
    let step = unit(heading);
    let k = (out / (step.0 as f64).hypot(step.1 as f64)).round() as i64;
    let turn = Point::new(Nm(start.x.0 + step.0 * k), Nm(start.y.0 + step.1 * k));
    let (along, _) = frame(start, heading, joint);
    let (gone, _) = frame(start, heading, turn);
    if k <= 0 || gone >= along {
        return None;
    }
    let rest = lead_in(turn, joint, heading, corner, true);
    let sound = rest.len() == 3
        || corner == CornerMode::Any
        || rest
            .windows(2)
            .all(|w| octilinear((w[1].x.0 - w[0].x.0, w[1].y.0 - w[0].y.0)));
    sound.then(|| std::iter::once(start).chain(rest).collect())
}
