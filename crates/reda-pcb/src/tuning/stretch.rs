//! The stretch of route a pattern replaces:
//! from a point on the clicked Track to a point on it (an accordion) or on the route on
//! from it, round corners (a trombone or a sawtooth).
//!
//! The route is walked both ways from the clicked Track through joints where exactly one
//! other Track meets it end to end: one of the same Net, Layer and width, unlocked and in no
//! pattern. A Pad, a Via, a branch or any other Track ends it. The route runs the clicked
//! Track's way; each Track keeps its own direction, so putting the stretch back gives the
//! same rows.

use std::collections::BTreeSet;

use reda_command::CommandError;
use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, Track, TrackGeometry, Uuid};

use crate::copper::Item;
use crate::tuning::aim::show;
use crate::tuning::path::{Path, Seg};
use crate::tuning::reversed;

/// A Track on the route, and whether it runs against the route's direction.
#[derive(Clone, Debug)]
pub(crate) struct Link {
    pub track: Track,
    pub reversed: bool,
}

impl Link {
    /// Its centreline in the route's direction.
    pub(crate) fn along(&self) -> TrackGeometry {
        if self.reversed {
            reversed(&self.track.geometry)
        } else {
            self.track.geometry
        }
    }
}

/// The route through `track`, in its direction.
pub(crate) fn route(pcb: &PcbDocument, copper: &crate::Copper, track: &Track) -> Vec<Link> {
    let mut seen = BTreeSet::from([track.uuid]);
    let mut walk = |from: Point, mut current: Uuid| {
        let mut out = Vec::new();
        let mut p = from;
        loop {
            let others: Vec<Item> = copper
                .items_at(track.layer, p)
                .into_iter()
                .filter(|i| {
                    *i != (Item::Track { uuid: current })
                        && !i.is_artwork()
                        && !matches!(i, Item::Zone { .. })
                })
                .collect();
            let [Item::Track { uuid }] = others[..] else {
                break;
            };
            let Some(next) = pcb.track(uuid) else {
                break;
            };
            let (a, b) = next.geometry.ends();
            let joins = (a == p || b == p)
                && next.net == track.net
                && next.layer == track.layer
                && next.width == track.width
                && !next.locked
                && pcb.pattern_of_track(uuid).is_none();
            if !joins || !seen.insert(uuid) {
                break;
            }
            // Leaving `p` along the next Track: it runs away from `p` the route's way when
            // it starts there.
            out.push((next.clone(), a == p, if a == p { b } else { a }));
            p = if a == p { b } else { a };
            current = uuid;
        }
        out
    };
    let (start, end) = track.geometry.ends();
    let ahead = walk(end, track.uuid);
    let behind = walk(start, track.uuid);
    let mut links: Vec<Link> = behind
        .into_iter()
        .rev()
        .map(|(t, starts_here, _)| Link {
            track: t,
            // Walking backwards, a Track that starts at the joint runs against the route.
            reversed: starts_here,
        })
        .collect();
    links.push(Link {
        track: track.clone(),
        reversed: false,
    });
    links.extend(ahead.into_iter().map(|(t, starts_here, _)| Link {
        track: t,
        reversed: !starts_here,
    }));
    links
}

/// The point of the straight `(s, e)` nearest `p`, how far along it is (0 to 1), and how
/// far `p` is from it.
fn nearest(p: Point, ends: (Point, Point)) -> (Point, f64, f64) {
    nearest_keeping(p, ends, false)
}

/// [`nearest`], keeping `p` itself where it lies on the line to its rounding and `keep`
/// says it was given: a point the Tool rounded onto the line ([`onto_track`]) or a pair's
/// square end (`pair::square_end`), so the command lays what the Tool showed.
fn nearest_keeping(p: Point, (s, e): (Point, Point), keep: bool) -> (Point, f64, f64) {
    let (dx, dy) = ((e.x.0 - s.x.0) as f64, (e.y.0 - s.y.0) as f64);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        ((((p.x.0 - s.x.0) as f64) * dx + ((p.y.0 - s.y.0) as f64) * dy) / len2).clamp(0.0, 1.0)
    };
    let q = [s.x.0 as f64 + t * dx, s.y.0 as f64 + t * dy];
    let off = (p.x.0 as f64 - q[0]).hypot(p.y.0 as f64 - q[1]);
    let q = if t == 0.0 {
        s
    } else if t == 1.0 {
        e
    } else if keep && off <= 1.0 {
        p
    } else {
        on_line(q, (dx, dy), s)
    };
    (q, t, off)
}

/// The whole-nanometre point by `q` (on the line through `s` along `(dx, dy)`) nearest the
/// line, then nearest `q`: the pieces a pattern leaves of a Track at an angle then stay on
/// its line, and keep their gap to a neighbour, a pair partner's, within the rounding it had.
fn on_line(q: [f64; 2], (dx, dy): (f64, f64), s: Point) -> Point {
    let len = dx.hypot(dy);
    let (rx, ry) = (q[0].round() as i64, q[1].round() as i64);
    let off = |x: i64, y: i64| (((x - s.x.0) as f64) * dy - ((y - s.y.0) as f64) * dx).abs() / len;
    let fine = |v: f64| (v * 1e6).round() as i64;
    let mut best = (i64::MAX, i64::MAX, Point::new(Nm(rx), Nm(ry)));
    for ex in -1..=1 {
        for ey in -1..=1 {
            let (x, y) = (rx + ex, ry + ey);
            let near = (x as f64 - q[0]).hypot(y as f64 - q[1]);
            let key = (fine(off(x, y)), fine(near));
            if (key.0, key.1) < (best.0, best.1) {
                best = (key.0, key.1, Point::new(Nm(x), Nm(y)));
            }
        }
    }
    best.2
}

/// The point of a straight Track's centreline from `s` to `e` nearest `p`, and how far
/// along it is, refused where `p` is off the Track's copper.
pub(crate) fn on_track(
    p: Point,
    ends: (Point, Point),
    width: Nm,
    pointer: &str,
) -> Result<(Point, f64), CommandError> {
    on_track_keeping(p, ends, width, pointer, true)
}

/// [`on_track`] for a pointer's point, never kept as it is: the Tool's click, rounded
/// onto the line ([`on_line`]) so a command given it keeps it.
pub(crate) fn onto_track(
    p: Point,
    ends: (Point, Point),
    width: Nm,
    pointer: &str,
) -> Result<(Point, f64), CommandError> {
    on_track_keeping(p, ends, width, pointer, false)
}

fn on_track_keeping(
    p: Point,
    ends: (Point, Point),
    width: Nm,
    pointer: &str,
    keep: bool,
) -> Result<(Point, f64), CommandError> {
    let (q, t, off) = nearest_keeping(p, ends, keep);
    if off > width.0 as f64 / 2.0 + 1.0 {
        return Err(CommandError::invalid_params(
            pointer,
            format!(
                "the point is not on the Track: it is {} from its centreline",
                show(off.round() as i64, false)
            ),
        ));
    }
    Ok((q, t))
}

/// A stretch of route between two points, ready to be replaced by a pattern.
#[derive(Clone, Debug)]
pub(crate) struct Stretch {
    /// The Tracks it runs along, in the route's direction.
    pub links: Vec<Link>,
    /// Its start and end in the route's direction.
    pub lo: Point,
    pub hi: Point,
    /// Whether `from` comes before `to` in the route's direction.
    pub forward: bool,
    /// What it replaces, each piece in its own Track's direction, in the route's order.
    pub path: Vec<TrackGeometry>,
    /// The first Track's part before the stretch, and the last one's after it, each in its
    /// own Track's direction.
    pub before: Option<TrackGeometry>,
    pub after: Option<TrackGeometry>,
}

impl Stretch {
    /// The route from `from` to `to`, for the shapes to lay.
    pub(crate) fn walk(&self) -> Path {
        let pieces: Vec<Seg> = self
            .path
            .iter()
            .zip(&self.links)
            .filter_map(|(g, link)| Seg::of(&if link.reversed { reversed(g) } else { *g }))
            .collect();
        if self.forward {
            Path::new(pieces)
        } else {
            Path::new(pieces.iter().rev().map(Seg::reversed).collect())
        }
    }

    /// The Tracks it runs along.
    pub(crate) fn tracks(&self) -> Vec<Uuid> {
        self.links.iter().map(|l| l.track.uuid).collect()
    }
}

/// The stretch from `from` on `track` to `to`: on `track` itself when `corners` is false,
/// otherwise anywhere on the route on from it. Both ends lie on straight Tracks.
pub(crate) fn stretch(
    pcb: &PcbDocument,
    copper: &crate::Copper,
    track: &Track,
    ends: (Point, Point),
    corners: bool,
) -> Result<Stretch, CommandError> {
    stretch_keeping(pcb, copper, track, ends, corners, true)
}

/// [`stretch`] for a pattern on one Track's line: an end so near the end of its Track that
/// a micro-segment would be left of it goes on to that end.
pub(crate) fn whole_stretch(
    pcb: &PcbDocument,
    copper: &crate::Copper,
    track: &Track,
    ends: (Point, Point),
    corners: bool,
) -> Result<Stretch, CommandError> {
    let found = stretch(pcb, copper, track, ends, corners)?;
    let micro = crate::route::smoothing::micro_segment(pcb, track.net).0 as f64;
    let short = |g: &Option<TrackGeometry>| g.as_ref().is_some_and(|g| g.length() <= micro);
    let (before, after) = (short(&found.before), short(&found.after));
    if !before && !after {
        return Ok(found);
    }
    let first = found.links.first().map(|l| l.along().ends().0);
    let last = found.links.last().map(|l| l.along().ends().1);
    let lo = first.filter(|_| before).unwrap_or(found.lo);
    let hi = last.filter(|_| after).unwrap_or(found.hi);
    let ends = if found.forward { (lo, hi) } else { (hi, lo) };
    stretch(pcb, copper, track, ends, corners)
}

fn stretch_keeping(
    pcb: &PcbDocument,
    copper: &crate::Copper,
    track: &Track,
    (from, to): (Point, Point),
    corners: bool,
    keep: bool,
) -> Result<Stretch, CommandError> {
    let TrackGeometry::Line { from: s, to: e } = track.geometry else {
        return Err(CommandError::rejected(if corners {
            "a pattern starts and ends on a straight Track, and this Track is an arc"
        } else {
            "an accordion sits on one straight segment, and this Track is an arc"
        }));
    };
    let (a, ta) = on_track_keeping(from, (s, e), track.width, "/from", keep)?;
    let links = if corners {
        route(pcb, copper, track)
    } else {
        vec![Link {
            track: track.clone(),
            reversed: false,
        }]
    };
    let at = links
        .iter()
        .position(|l| l.track.uuid == track.uuid)
        .unwrap_or(0);
    // The link `to` is on: the clicked Track first, then the nearest straight one.
    let (b, tb, bt) = if corners {
        // Every straight link `to` is on, the clicked Track first, else the nearest.
        let mut best: Option<(Point, f64, usize, f64)> = None;
        let mut on_arc = false;
        for (i, link) in links.iter().enumerate() {
            let reach = link.track.width.0 as f64 / 2.0 + 1.0;
            match link.along() {
                TrackGeometry::Line { from: ls, to: le } => {
                    let (q, t, off) = nearest_keeping(to, (ls, le), keep);
                    // At a joint, `to` is on both Tracks: the one nearer the clicked
                    // Track keeps the stretch from a piece of no length.
                    let better = best.is_none_or(|b| {
                        b.2 != at
                            && (i == at
                                || off < b.3
                                || (off == b.3 && i.abs_diff(at) < b.2.abs_diff(at)))
                    });
                    if off <= reach && better {
                        best = Some((q, t, i, off));
                    }
                }
                arc @ TrackGeometry::Arc { .. } => {
                    on_arc |= arc.arc().is_some_and(|core| {
                        core.nearest([to.x.0 as f64, to.y.0 as f64]).1 <= reach
                    });
                }
            }
        }
        match best {
            Some((q, t, i, _)) => (q, t, i),
            None if on_arc => {
                return Err(CommandError::invalid_params(
                    "/to",
                    "the point is on an arc: a pattern starts and ends on a straight Track",
                ));
            }
            None => {
                return Err(CommandError::invalid_params(
                    "/to",
                    "the point is not on the route from the Track: a pattern runs along one \
                     Net's route on one Layer, up to a Via, a Pad or a branch",
                ));
            }
        }
    } else {
        let (q, t) = on_track_keeping(to, (s, e), track.width, "/to", keep)?;
        (q, t, at)
    };
    if a == b {
        return Err(CommandError::invalid_params(
            "/to",
            "`to` is where `from` is: the stretch has no length",
        ));
    }
    let forward = (at, ta) <= (bt, tb);
    let ((i_lo, t_lo, lo), (i_hi, t_hi, hi)) = if forward {
        ((at, ta, a), (bt, tb, b))
    } else {
        ((bt, tb, b), (at, ta, a))
    };
    let links: Vec<Link> = links[i_lo..=i_hi].to_vec();
    let last = links.len() - 1;
    let own = |link: &Link, g: TrackGeometry| if link.reversed { reversed(&g) } else { g };
    let mut path = Vec::new();
    for (i, link) in links.iter().enumerate() {
        let g = link.along();
        let (gs, ge) = g.ends();
        let piece = match g {
            TrackGeometry::Line { .. } => {
                let start = if i == 0 { lo } else { gs };
                let end = if i == last { hi } else { ge };
                TrackGeometry::Line {
                    from: start,
                    to: end,
                }
            }
            arc => arc,
        };
        path.push(own(link, piece));
    }
    let first = &links[0];
    let (fs, _) = first.along().ends();
    let before =
        (t_lo > 0.0 && lo != fs).then(|| own(first, TrackGeometry::Line { from: fs, to: lo }));
    let end = &links[last];
    let (_, ee) = end.along().ends();
    let after =
        (t_hi < 1.0 && hi != ee).then(|| own(end, TrackGeometry::Line { from: hi, to: ee }));
    Ok(Stretch {
        links,
        lo,
        hi,
        forward,
        path,
        before,
        after,
    })
}

/// The route a pattern on `track` may run along, in its direction: every Track through
/// plain joints when `corners`, else the Track alone.
pub(crate) fn reach(
    pcb: &PcbDocument,
    copper: &crate::Copper,
    track: &Track,
    corners: bool,
) -> Vec<Track> {
    if corners {
        route(pcb, copper, track)
            .into_iter()
            .map(|l| l.track)
            .collect()
    } else {
        vec![track.clone()]
    }
}

/// The point of a straight Track of `pieces` nearest `p`; `None` where none is straight.
pub(crate) fn nearest_on(pieces: &[Track], p: Point) -> Option<Point> {
    pieces
        .iter()
        .filter_map(|t| match t.geometry {
            TrackGeometry::Line { from, to } => {
                let (q, _, off) = nearest(p, (from, to));
                Some((q, off))
            }
            TrackGeometry::Arc { .. } => None,
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(q, _)| q)
}
