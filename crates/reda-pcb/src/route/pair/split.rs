//! Splitting a pair round an obstacle:
//! with
//! `pcb.route.pair_split` on, the two Tracks may pass on either side of what is in the way.
//!
//! - **When:** in `push`, `hug_push` and `walkaround` (and the automatic modes, which act
//!   as `push`), where the centreline the cursor asks for runs into something a push can't
//!   move: a Pad, a Via (locked, held by what is on it, with `pcb.route.push_vias` off,
//!   or where the push past it found no legal result), a locked Track, a Tuning Pattern, free copper Text and Graphics,
//!   a Keepout, a Board Cutout or a hole. An obstacle the centreline misses is the body's
//!   to walk round. In `stop` the pair stops, as every Tool does.
//! - **Each Track's way round** ([`Pass`]) is a straight stretch along the centreline's
//!   line at the least offset that keeps the rules with the obstacle, never nearer than
//!   half the pitch, and a bend at each end as near the obstacle as the rules allow.
//! - **The coupled run ends before the obstacle** and each Track goes on through its
//!   stretch as an end Lead-in. The route goes on from the two stretches' ends as from a
//!   Rule Area's edge with the values unchanged, so the pair couples again by its fresh
//!   Lead-ins, on the line it was on.
//! - **Several in a row** are split round one by one, each the first the centreline meets
//!   from where the route goes on. Two too near each other for a pitch of coupled run
//!   between them are split round as one.
//! - **No split** where a Track's way round breaks a rule with anything else (one side has
//!   no room), or nothing goes on past the obstacle: the body does as it would.

use super::tight::{Frame, Onward, ended};
use super::*;
use crate::copper::Item;
use crate::route::board::{Laid, RouteBoard};

/// How far past the obstacle's own extent, in nm, a way round is looked for: more than any
/// clearance.
const REACH: f64 = 20_000_000.0;

/// Kept beyond the least offset, in nm, for the rounding of both a Track's ends.
const ROUNDING: f64 = 2.0;

/// The most obstacles split round as one.
const MAX_GROUP: usize = 8;

/// One thing in the way that a push can't move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fixed {
    Copper(Item),
    Keepout(Uuid),
    /// A Board Cutout, or the Footprint or Free Pad of a non-plated hole.
    Edge(Uuid),
}

/// The two Tracks' way round one obstacle, or several as one, along a [`Frame`].
struct Pass {
    /// How far to its own side of the line each Track passes, positive first.
    off: [f64; 2],
    /// Where along the line each Track reaches that offset, and where it leaves it.
    from: [f64; 2],
    to: [f64; 2],
    /// Where along the line the Tracks leave the pair's pitch, and where both can be back
    /// at it.
    leaves: f64,
    joins: f64,
}

/// Works out where the pair can pass.
struct Splitter<'a> {
    copper: &'a Copper,
    pcb: &'a PcbDocument,
    r: &'a PairRoute,
    moved: Moved,
    corner: CornerMode,
    /// `1` for the positive Net on the left, `-1` on the right.
    side: f64,
    /// Every Tuning Pattern's Tracks, which nothing pushes.
    patterned: Vec<Uuid>,
    /// The Vias this click's push moved out of the way.
    pushed: Vec<Uuid>,
    /// In `hug_push`, where the body goes round before it pushes, the board that says which
    /// Vias a push may move.
    pushable: Option<RouteBoard<'a>>,
}

impl Splitter<'_> {
    /// What of `found` a push can't move.
    fn fixed(&self, found: &Obstacles) -> Vec<Fixed> {
        let copper = found.copper.iter().filter_map(|h| match h.item {
            item if item.object() == OWN => None,
            Item::Track { uuid } => {
                let locked = self.pcb.track(uuid).is_none_or(|t| t.locked);
                (locked || self.patterned.contains(&uuid)).then_some(Fixed::Copper(h.item))
            }
            Item::Via { uuid } if self.makes_way(uuid) => None,
            item => Some(Fixed::Copper(item)),
        });
        copper
            .chain(found.keepouts.iter().map(|&k| Fixed::Keepout(k)))
            .chain(found.edges.iter().map(|&e| Fixed::Edge(e)))
            .collect()
    }

    /// Whether Via `uuid` makes way for a push. A push goes round one it
    /// can't move, which then counts as fixed.
    fn makes_way(&self, uuid: Uuid) -> bool {
        self.pushed.contains(&uuid)
            || (self.pushable.as_ref()).is_some_and(|board| board.moves_via(uuid))
    }

    /// The box around `what` on the route's Layer: its lower and upper corners.
    fn bounds(&self, what: Fixed) -> Option<([i64; 2], [i64; 2])> {
        let around = |a: ([i64; 2], [i64; 2]), b: ([i64; 2], [i64; 2])| {
            (
                [a.0[0].min(b.0[0]), a.0[1].min(b.0[1])],
                [a.1[0].max(b.1[0]), a.1[1].max(b.1[1])],
            )
        };
        match what {
            Fixed::Copper(item) => {
                let lands = (self.copper.item_pieces(item).into_iter())
                    .filter(|(layer, _)| *layer == self.r.layer)
                    .map(|(_, shape)| shape.bounds())
                    .reduce(around);
                // A land left off this Layer leaves the hole.
                lands.or_else(|| match item {
                    Item::Via { uuid } => {
                        (self.pcb.via(uuid)).map(|v| Shape::disc(v.at, v.hole).bounds())
                    }
                    _ => None,
                })
            }
            Fixed::Keepout(uuid) => (self.pcb.keepouts())
                .find(|k| k.uuid == uuid)
                .map(crate::keepout::bounds),
            Fixed::Edge(uuid) => crate::drc::edge::Edge::all(self.pcb)
                .iter()
                .find(|e| e.uuid == uuid && !e.keeps_inside)
                .map(crate::drc::edge::Edge::bounds)
                .or_else(|| {
                    (self.copper.bare_holes())
                        .filter(|h| h.objects.contains(&uuid))
                        .map(|h| h.shape.bounds())
                        .reduce(around)
                }),
        }
    }

    /// What the centreline piece `a`–`b` itself runs into that a push can't move, in the
    /// order it meets them.
    fn met(&self, a: Point, b: Point) -> Vec<Fixed> {
        // As a Track as thin as can be: what it touches, not what it comes near.
        let line = PairRoute {
            width: Nm(2),
            left: Vec::new(),
            ..self.r.clone()
        };
        let mut found = Obstacles::default();
        for net in 0..2 {
            found.extend(hits((self.copper, self.pcb, &self.moved), &line, net, a, b));
        }
        found.copper.retain(|h| h.actual == Nm::ZERO);
        let frame = Frame::new(a, delta(a, b));
        let length = start::distance(a, b);
        let mut out: Vec<(f64, Fixed)> = Vec::new();
        for what in self.fixed(&found) {
            let Some(extent) = self.extent(&frame, &[what]) else {
                continue;
            };
            // An edge is named from its clearance on: the line must cross its box.
            let crossed = extent.0 < length && extent.1 > 0.0 && extent.2 < 0.0 && extent.3 > 0.0;
            if (!matches!(what, Fixed::Edge(_)) || crossed) && !out.iter().any(|o| o.1 == what) {
                out.push((extent.0, what));
            }
        }
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.into_iter().map(|o| o.1).collect()
    }

    /// How far `group` reaches in `frame`: least and most along, then least and most to
    /// the left.
    fn extent(&self, frame: &Frame, group: &[Fixed]) -> Option<(f64, f64, f64, f64)> {
        let mut out = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for &what in group {
            let (lo, hi) = self.bounds(what)?;
            for x in [lo[0], hi[0]] {
                for y in [lo[1], hi[1]] {
                    let (along, left) = frame.of(Point::new(Nm(x), Nm(y)));
                    out = (
                        out.0.min(along),
                        out.1.max(along),
                        out.2.min(left),
                        out.3.max(left),
                    );
                }
            }
        }
        Some(out)
    }

    /// Whether Net `net`'s Track from `a` to `b` keeps the rules with `group`.
    fn clear(&self, group: &[Fixed], net: usize, a: Point, b: Point) -> bool {
        let found = hits((self.copper, self.pcb, &self.moved), self.r, net, a, b);
        !self.fixed(&found).iter().any(|w| group.contains(w))
    }

    /// The side of the line Net `net` runs on.
    fn side_of(&self, net: usize) -> f64 {
        if net == 0 { self.side } else { -self.side }
    }

    /// How far along the line a Track goes while it steps `across` it.
    fn slant(&self, across: f64) -> f64 {
        if self.corner.straight() == CornerMode::Deg90 {
            0.0
        } else {
            across
        }
    }

    /// The way round `group` along `frame`; `None` where a Track has none.
    fn pass(&self, frame: &Frame, group: &[Fixed]) -> Option<Pass> {
        let (from, to, low, high) = self.extent(frame, group)?;
        let half = self.r.pitch().0 as f64 / 2.0;
        let mut off = [half; 2];
        for (net, off) in off.iter_mut().enumerate() {
            let side = self.side_of(net);
            let clear = |o: f64| {
                let at = |t: f64| frame.point(t, side * o);
                self.clear(group, net, at(from - half), at(to + half))
            };
            if clear(half) {
                continue;
            }
            let far = half.max(if side > 0.0 { high } else { -low }) + REACH;
            *off = least(half, far, clear)? + ROUNDING;
        }
        // Where each Track may turn at the earliest and the latest: the leg between its
        // own offset and the pair's keeps the rules too.
        let middle = (from + to) / 2.0;
        let mut out = Pass {
            off,
            from: [middle; 2],
            to: [middle; 2],
            leaves: middle,
            joins: middle,
        };
        for (net, &off) in off.iter().enumerate() {
            let (side, across) = (self.side_of(net), off - half);
            let slant = self.slant(across);
            if across == 0.0 {
                continue;
            }
            let far = (to - from) / 2.0 + off + REACH;
            let turn = |way: f64| {
                least(0.0, far, |back: f64| {
                    let t = middle + way * back;
                    self.clear(
                        group,
                        net,
                        frame.point(t, side * off),
                        frame.point(t + way * slant, side * half),
                    )
                })
                .map(|back| middle + way * (back + ROUNDING))
            };
            out.from[net] = turn(-1.0)?;
            out.to[net] = turn(1.0)?;
            out.leaves = out.leaves.min(out.from[net] - slant);
            out.joins = out.joins.max(out.to[net] + slant);
        }
        // Neither Track's bend a micro-segment behind the other's.
        let micro = self.r.micro.0 as f64;
        for (net, &off) in off.iter().enumerate() {
            let slant = self.slant(off - half);
            let late = out.from[net] - slant - out.leaves;
            if late > 0.0 && late <= 2.0 * micro {
                out.from[net] -= late;
            }
        }
        Some(out)
    }

    /// Each Track's end Lead-in through `pass` from its end in `ends`: along the line, out
    /// to its offset and on to where it may turn back.
    fn leads(&self, frame: &Frame, pass: &Pass, ends: [Point; 2]) -> [Vec<Point>; 2] {
        let step = rails::unit(frame.heading);
        let per = (step.0 as f64).hypot(step.1 as f64);
        [0, 1].map(|net| {
            let left = self.side_of(net) * pass.off[net];
            let out = frame.point(pass.from[net], left);
            let along = pass.to[net] - pass.from[net];
            let back = if rails::octilinear(frame.heading) {
                let k = (along / per).ceil() as i64;
                Point::new(Nm(out.x.0 + step.0 * k), Nm(out.y.0 + step.1 * k))
            } else {
                frame.point(pass.to[net], left)
            };
            let half = self.r.pitch().0 as f64 / 2.0;
            let mut path = if pass.off[net] <= half {
                vec![ends[net]]
            } else {
                rails::lead_in(ends[net], out, frame.heading, self.corner, false)
            };
            path.push(back);
            simplify(&path)
        })
    }
}

/// The least value from `lo` to `hi` where `clear` holds, to the nanometre, where it holds
/// from some value on; `None` where it doesn't at `hi`.
fn least(lo: f64, hi: f64, clear: impl Fn(f64) -> bool) -> Option<f64> {
    if !clear(hi) {
        return None;
    }
    let (mut lo, mut hi) = (lo, hi);
    while hi - lo > 1.0 {
        let mid = (lo + hi) / 2.0;
        if clear(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Some(hi.ceil())
}

/// The click `r` would place toward `cursor` split round the first fixed obstacle its
/// centreline runs into, the run ended before it: `None` where it runs into none, or no
/// split fits. `out` is the click with no split.
pub(super) fn split(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    s: &PairSettings,
    (cursor, targets, n): (Point, Option<[Point; 2]>, usize),
    out: &PairProposed,
) -> Option<PairProposed> {
    if !s.split || !s.goes_round() || n >= super::edges::MAX_EDGES {
        return None;
    }
    // The way the cursor asks for, whatever is on it.
    let run = run(copper, pcb, r, cursor, targets, s)?;
    let ahead = rails::dedup(&run.ahead);
    let reaches = |p: &PairProposed| p.places() && p.blocked.is_empty();
    let pushes = s.smoothing.push_vias && out.fell_back.is_none() && reaches(out);
    let hugs = s.mode() == ObstacleMode::HugPush;
    let splitter = Splitter {
        pushed: (out.pushed.iter())
            .filter_map(|p| p.via.as_ref().map(|v| v.uuid))
            .collect(),
        pushable: (pushes && hugs).then(|| {
            let laid = Laid {
                lines: true,
                joints: true,
                moved: &r.pushed,
                ..Laid::default()
            };
            RouteBoard::with(copper, pcb, &[], laid)
        }),
        copper,
        pcb,
        r,
        moved: Moved::of(&r.pushed),
        corner: s.corner,
        side: if run.first == Side::Left { 1.0 } else { -1.0 },
        patterned: (pcb.tuning_patterns())
            .flat_map(|p| p.all_segments().copied())
            .collect(),
    };
    let (piece, met) = (ahead.windows(2))
        .map(|w| (w, splitter.met(w[0], w[1])))
        .find(|(_, met)| !met.is_empty())?;
    let frame = Frame::new(piece[0], delta(piece[0], piece[1]));
    let mut group = vec![met[0]];
    let mut pass = splitter.pass(&frame, &group)?;
    // Those after it with no room to couple again before them go with it.
    let pitch = r.pitch().0 as f64;
    for &next in met[1..].iter().take(MAX_GROUP - 1) {
        let near = splitter
            .pass(&frame, &[next])
            .is_none_or(|p| p.leaves < pass.joins + pitch);
        if !near {
            break;
        }
        group.push(next);
        pass = splitter.pass(&frame, &group)?;
    }
    if pass.leaves <= 0.0 {
        return None;
    }
    let on = Frame::new(frame.point(pass.leaves.floor(), 0.0), frame.heading);
    let onward = Onward {
        width: r.width,
        gap: r.gap,
        shrunk: r.shrunk,
    };
    let cut = ended(
        copper,
        pcb,
        r,
        s,
        (cursor, targets, n),
        (on, onward),
        |ends, _| Some(splitter.leads(&frame, &pass, ends)),
    )?;
    // Where the split gets no further than the body does, the body has it.
    (reaches(&cut) || !reaches(out)).then_some(cut)
}
