//! Where a pattern's copper may touch other copper of its Net.
//!
//! A pattern's segments are ordinary Tracks to Signal Length, which joins two Tracks
//! wherever their copper touches ([`crate::length::join`]). A join shorter than the way
//! along the route between its two points lets the measured route cut across the pattern,
//! so the figure falls short of what the pattern adds. The shapes treat such a touch as
//! something in the way (tuning.md#obstacles): a fold or tooth lowers to clear it or is
//! left out, and a trombone's body shortens or starts later.
//!
//! - [`Ends`] checks copper against the Tracks beyond each end of the stretch, which every
//!   shape keeps: the stretch's first and last Tracks' parts outside it, and the Tracks
//!   joined to those, each with its own width.
//! - [`in_order`] checks a whole line of copper against itself, and [`floor`] is how low a
//!   fold or tooth may be for its own.
//! - [`off_route`] checks a piece of copper against the route it stands on, and
//!   [`apart_along`] against other copper standing on the route.

use reda_model::geom::Nm;
use reda_model::{PcbDocument, TrackGeometry, Uuid};

use super::path::{F, Path};
use super::stretch::Stretch;
use crate::length::join::{Centre, dist, f, joins};
use crate::{Copper, Item};

/// What a join may fall short of the way along the line by, for rounding, nm.
const ROUNDING: f64 = 2.0;

/// A Track beyond one end of the stretch: its centreline, its width, and how far along
/// the route from that end its start and its end are.
#[derive(Clone, Copy, Debug)]
struct Beyond {
    centre: Centre,
    width: f64,
    u0: f64,
    u1: f64,
}

/// The copper beyond both ends of a stretch.
#[derive(Clone, Debug, Default)]
pub(crate) struct Ends {
    /// Each end of the stretch and the Tracks beyond it.
    ends: Vec<(F, Vec<Beyond>)>,
    /// What splitting the route at each end of the stretch takes from Signal Length with
    /// nothing laid, nm: within about a Track width past a sharp corner the new Track end
    /// touches the Track before the corner. No pattern can avoid it, so a join no shorter
    /// than that is not the pattern's.
    cuts: [f64; 2],
}

impl Ends {
    /// The copper beyond the ends of `stretch` on the board.
    pub(crate) fn new(pcb: &PcbDocument, copper: &Copper, stretch: &Stretch) -> Ends {
        let own: Vec<Uuid> = stretch.tracks();
        let (Some(first), Some(last)) = (stretch.links.first(), stretch.links.last()) else {
            return Ends::default();
        };
        let width = first.track.width.0 as f64;
        // Each end: where the stretch ends, and the part of its Track outside it.
        let sides = [
            (f(stretch.lo), stretch.before),
            (f(stretch.hi), stretch.after),
        ];
        let mut ends: Vec<(F, Vec<Beyond>)> = sides
            .iter()
            .map(|&(at, part)| {
                let beyond = part
                    .map(|g| {
                        let (s, e) = g.ends();
                        Beyond {
                            centre: Centre::of(&g),
                            width,
                            u0: dist(f(s), at),
                            u1: dist(f(e), at),
                        }
                    })
                    .into_iter()
                    .collect();
                (at, beyond)
            })
            .collect();
        // The end Track's line beyond each end: its part outside, or just the end.
        let outer = |(at, part): (F, Option<TrackGeometry>)| {
            part.map_or((at, at), |g| {
                let (s, e) = g.ends();
                (f(s), f(e))
            })
        };
        // The Tracks joined to the end Tracks, each on the end it joins nearest.
        let mut joined: Vec<Uuid> = [first, last]
            .iter()
            .flat_map(|l| copper.contacts(Item::Track { uuid: l.track.uuid }))
            .filter_map(|i| match i {
                Item::Track { uuid } if !own.contains(&uuid) => Some(uuid),
                _ => None,
            })
            .collect();
        joined.sort();
        joined.dedup();
        for uuid in joined {
            let Some(t) = pcb.track(uuid) else { continue };
            if t.layer != first.track.layer || t.net != first.track.net {
                continue;
            }
            let (j0, j1) = t.geometry.ends();
            let (j0, j1) = (f(j0), f(j1));
            // Where it joins: its end nearest the line beyond each end of the stretch.
            let near: Vec<(f64, F, bool)> = sides
                .iter()
                .map(|&side| {
                    let line = outer(side);
                    let ((d0, m0), (d1, m1)) = (onto(j0, line), onto(j1, line));
                    if d0 <= d1 {
                        (d0, m0, true)
                    } else {
                        (d1, m1, false)
                    }
                })
                .collect();
            let k = usize::from(near[1].0 < near[0].0);
            let (d, m, starts) = near[k];
            // How far its joined end is from the stretch's end along the route.
            let base = dist(m, ends[k].0) + d;
            let length = t.geometry.length();
            let (u0, u1) = if starts {
                (base, base + length)
            } else {
                (base + length, base)
            };
            ends[k].1.push(Beyond {
                centre: Centre::of(&t.geometry),
                width: t.width.0 as f64,
                u0,
                u1,
            });
        }
        let cuts = if stretch.before.is_some() || stretch.after.is_some() {
            [
                (stretch.before).map_or(0.0, |_| cut(&stretch.path, width, &ends[0].1, true)),
                (stretch.after).map_or(0.0, |_| cut(&stretch.path, width, &ends[1].1, false)),
            ]
        } else {
            [0.0; 2]
        };
        Ends { ends, cuts }
    }

    /// What the two splits take from Signal Length whatever is laid, nm.
    pub(crate) fn cut(&self) -> f64 {
        self.cuts.iter().sum()
    }

    /// Whether `pieces` (a pattern's copper, `width` wide) join the copper beyond the
    /// stretch's ends no shorter than the way along the route: from a point of the pattern
    /// to an end is at least the straight distance.
    pub(crate) fn clear(&self, pieces: &[TrackGeometry], width: f64) -> bool {
        pieces.iter().all(|g| {
            let c = Centre::of(g);
            (self.ends.iter().zip(self.cuts)).all(|((at, beyond), cut)| {
                beyond.iter().all(|b| {
                    joins(&c, width, &b.centre, b.width).iter().all(|j| {
                        let u = b.u0 + (b.u1 - b.u0) * j.b;
                        j.length >= dist(c.at(j.a), *at) + u - cut - ROUNDING
                    })
                })
            })
        })
    }
}

/// How much shorter than the route the longest cut from `path`, `width` wide, to the
/// Tracks `beyond` its start (or its end) is; 0 where they join in order.
fn cut(path: &[TrackGeometry], width: f64, beyond: &[Beyond], start: bool) -> f64 {
    let total: f64 = path.iter().map(TrackGeometry::length).sum();
    let mut before = 0.0;
    let mut most = 0.0f64;
    for g in path {
        let (c, length) = (Centre::of(g), g.length());
        for b in beyond {
            for j in joins(&c, width, &b.centre, b.width) {
                let along = before + length * j.a;
                let to_end = if start { along } else { total - along };
                most = most.max(to_end + b.u0 + (b.u1 - b.u0) * j.b - j.length);
            }
        }
        before += length;
    }
    if most > ROUNDING { most } else { 0.0 }
}

/// How far `p` is from the straight `(a, b)`, and the point of it nearest `p`.
fn onto(p: F, (a, b): (F, F)) -> (f64, F) {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let l2 = ab[0] * ab[0] + ab[1] * ab[1];
    let t = if l2 == 0.0 {
        0.0
    } else {
        (((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1]) / l2).clamp(0.0, 1.0)
    };
    let m = [a[0] + ab[0] * t, a[1] + ab[1] * t];
    (dist(p, m), m)
}

/// Whether the line `pieces` (in order of travel, each with its width) joins itself no
/// shorter than the way along it between the join's two points.
pub(crate) fn in_order(pieces: &[(TrackGeometry, f64)]) -> bool {
    in_order_within(pieces, 0.0)
}

/// [`in_order`], a join up to `cut` nm shorter allowed: what splitting the route takes
/// with nothing laid ([`Ends::cut`]).
pub(crate) fn in_order_within(pieces: &[(TrackGeometry, f64)], cut: f64) -> bool {
    let centres: Vec<(Centre, f64, f64, f64)> = {
        let mut at = 0.0;
        pieces
            .iter()
            .map(|(g, w)| {
                let l = g.length();
                let out = (Centre::of(g), *w, at, l);
                at += l;
                out
            })
            .collect()
    };
    let boxes: Vec<[f64; 4]> = pieces.iter().map(|(g, w)| bounds(g, *w)).collect();
    for i in 0..centres.len() {
        for j in i + 1..centres.len() {
            if apart(boxes[i], boxes[j]) {
                continue;
            }
            let (a, wa, sa, la) = centres[i];
            let (b, wb, sb, lb) = centres[j];
            for join in joins(&a, wa, &b, wb) {
                let along = (sb + join.b * lb) - (sa + join.a * la);
                if join.length < along.abs() - cut - ROUNDING {
                    return false;
                }
            }
        }
    }
    true
}

/// The least height in `min..=max` from which a shape's folds run their whole way: lower
/// ones touch themselves past their corners, and Signal Length would cut across there.
/// `None` where even `max` is too low. `drawn(h, max)` draws the shape with a fold `h`
/// high, alone and beside one `max` high.
///
/// Where the settings make even tall folds touch themselves (a mitre shorter than the
/// Track is wide), height doesn't help: such corners are the user's choice, and a fold
/// need only be higher than the Track is wide, so that it stands off the route.
pub(crate) fn floor(
    width: f64,
    (min, max): (Nm, Nm),
    drawn: &dyn Fn(Nm, Nm) -> Vec<Vec<TrackGeometry>>,
) -> Option<Nm> {
    let sound = |h: Nm, max: Nm| {
        drawn(h, max).iter().all(|line| {
            let pieces: Vec<(TrackGeometry, f64)> = line.iter().map(|g| (*g, width)).collect();
            in_order(&pieces)
        })
    };
    if sound(min, max) {
        return Some(min);
    }
    if !sound(max, max) {
        let tall = Nm(max.0 + 20 * width as i64);
        let off = Nm(width.ceil() as i64 + ROUNDING as i64);
        return (!sound(tall, tall) && off <= max).then_some(off.max(min));
    }
    let (mut low, mut high) = (min.0, max.0);
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        if sound(Nm(mid), max) {
            high = mid;
        } else {
            low = mid;
        }
    }
    // Clear of the join by more than what a join may fall short by.
    Some(Nm((high + 4 * ROUNDING as i64).min(max.0)))
}

/// Whether `pieces` (copper `width` wide standing on `path` between `s0` and `s1` along
/// it) join the route elsewhere no shorter than the way along it: from a point of the
/// route to the copper is at least the route's own way to `s0` or `s1`.
pub(crate) fn off_route(
    pieces: &[TrackGeometry],
    width: f64,
    path: &Path,
    (s0, s1): (f64, f64),
) -> bool {
    pieces.iter().all(|g| {
        let c = Centre::of(g);
        let bc = bounds(g, width);
        path.pieces.iter().enumerate().all(|(k, seg)| {
            let route = seg.geometry();
            if apart(bc, bounds(&route, width)) {
                return true;
            }
            let (start, end) = path.span(k);
            joins(&c, width, &Centre::of(&route), width)
                .iter()
                .all(|j| {
                    let s = start + (end - start) * j.b;
                    let way = (s0 - s).max(s - s1).max(0.0);
                    j.length >= way - ROUNDING
                })
        })
    })
}

/// Whether `pieces` (copper `width` wide standing between `span.0` and `span.1` along the
/// route) join other copper standing on it (`others`, each with its span) no shorter than
/// the way along the route between their spans.
pub(crate) fn apart_along(
    pieces: &[TrackGeometry],
    width: f64,
    (s0, s1): (f64, f64),
    others: &[(TrackGeometry, (f64, f64))],
) -> bool {
    pieces.iter().all(|g| {
        let c = Centre::of(g);
        let bc = bounds(g, width);
        others.iter().all(|(o, (o0, o1))| {
            if apart(bc, bounds(o, width)) {
                return true;
            }
            let way = (o0 - s1).max(s0 - o1).max(0.0);
            joins(&c, width, &Centre::of(o), width)
                .iter()
                .all(|j| j.length >= way - ROUNDING)
        })
    })
}

/// A piece's bounding box, grown by its width and a little, for a cheap reject.
fn bounds(g: &TrackGeometry, width: f64) -> [f64; 4] {
    let (lo, hi) = match g.arc() {
        Some(arc) => (
            [arc.centre[0] - arc.radius, arc.centre[1] - arc.radius],
            [arc.centre[0] + arc.radius, arc.centre[1] + arc.radius],
        ),
        None => {
            let (a, b) = g.ends();
            let (a, b) = (f(a), f(b));
            (
                [a[0].min(b[0]), a[1].min(b[1])],
                [a[0].max(b[0]), a[1].max(b[1])],
            )
        }
    };
    let grow = width + 2.0;
    [lo[0] - grow, lo[1] - grow, hi[0] + grow, hi[1] + grow]
}

/// Whether two grown boxes are apart.
fn apart(a: [f64; 4], b: [f64; 4]) -> bool {
    a[2] < b[0] || b[2] < a[0] || a[3] < b[1] || b[3] < a[1]
}
