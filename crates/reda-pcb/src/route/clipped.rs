//! Where a route that `stop` cut short ends: at the last clear point of the blocked
//! segment ([`last_clear`]), pulled back where that would leave a poor end
//! ([`clear_end`](Route::clear_end)). [`poor_end`] is the test, which a push also puts
//! its pushed lines' ends to.

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, Uuid};

use super::{Obstacles, Step};
use crate::copper::shape::Shape;
use crate::copper::{Copper, Item};

/// The point a fraction `t` of the way from `from` to `to`, floored to the nanometre.
fn along(from: Point, to: Point, t: f64) -> Point {
    Point::new(
        Nm((from.x.0 as f64 + (to.x.0 - from.x.0) as f64 * t).floor() as i64),
        Nm((from.y.0 as f64 + (to.y.0 - from.y.0) as f64 * t).floor() as i64),
    )
}

fn distance(a: Point, b: Point) -> f64 {
    ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64)
}

/// The furthest point from `from` towards `to` up to which the segment stays clear, to
/// the nanometre: it may be off grid, because pulling back to the grid could stop short
/// of a gap the route fits through.
pub(super) fn last_clear(
    check: &impl Fn(Point, Point) -> Obstacles,
    from: Point,
    to: Point,
) -> Point {
    if !check(from, from).is_empty() {
        return from;
    }
    furthest(from, to, |p| check(from, p).is_empty())
}

/// [`last_clear`] for any test of a point: the furthest point from `from` towards `to`
/// up to which `ok` holds, or `from` where it doesn't hold there.
pub(super) fn last_where(ok: impl Fn(Point) -> bool, from: Point, to: Point) -> Point {
    if !ok(from) {
        return from;
    }
    furthest(from, to, ok)
}

/// A point from `from` towards `to` where `ok` holds, found by halving: `from` is taken
/// to hold and `to` not to.
fn furthest(from: Point, to: Point, ok: impl Fn(Point) -> bool) -> Point {
    let length = distance(from, to);
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    while (hi - lo) * length > 1.0 {
        let mid = (lo + hi) / 2.0;
        if ok(along(from, to, mid)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    along(from, to, lo)
}

/// The route's copper on its Layer as it will be placed, to judge the end of a clipped
/// route by.
pub(super) struct Route<'a> {
    pub copper: &'a Copper,
    pub layer: Uuid,
    pub net: Option<Uuid>,
    /// The current leg's points placed before this move, and their width.
    pub leg: &'a [Point],
    pub leg_width: Nm,
    /// The longest segment DRC flags as a micro-segment; zero for none.
    pub micro: Nm,
    /// The route's copper on its Layer from its earlier steps ([`earlier`]): its legs
    /// there and its Vias' lands.
    pub earlier: Vec<Shape>,
    /// The board Tracks of the lines the route pushed: no longer where an end could sit
    /// on them, as the pushed copper replaces them.
    pub hidden: Vec<Uuid>,
}

/// The copper of a route's `steps` on `layer`, not on the board yet: its legs there and
/// its Vias' lands (`ends` are the route's Track ends, which keep a land live).
pub(super) fn earlier(
    copper: &Copper,
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Uuid,
    steps: &[Step],
    ends: &[(Uuid, Point)],
) -> Vec<Shape> {
    let mut out = Vec::new();
    for step in steps {
        match step {
            Step::Leg(l) if l.layer == layer => {
                out.extend((l.points.windows(2)).map(|w| Shape::chain(w, l.width.0 / 2)));
            }
            Step::Leg(_) => {}
            Step::Via(at, members) => {
                for member in members {
                    let proposal = copper.propose_via(pcb, *at, net, *member, ends);
                    let (pieces, _) = proposal.pieces(pcb);
                    out.extend(
                        (pieces.into_iter())
                            .filter(|(l, _)| *l == layer && proposal.has_land(*l))
                            .map(|(_, shape)| shape),
                    );
                }
            }
        }
    }
    out
}

impl Route<'_> {
    /// `path` (each segment's width in `widths`) with its end pulled back so the route
    /// leaves no poor end, as the `poor_connection` check sees one: a Track end whose cap
    /// touches copper of its Net (the route's own included) while its centre lies on no
    /// copper. The end comes back along the last segment to a point where it is not poor;
    /// a last segment that then ends on the route's own earlier copper, or is no longer
    /// than a micro-segment, is dropped, and the segment before it is judged the same way.
    /// The pulled-back part keeps the rules, as part of a segment that did.
    pub fn clear_end(&self, path: &mut Vec<Point>, widths: &mut Vec<Nm>) {
        while path.len() >= 2 {
            let n = path.len();
            let (from, to) = (path[n - 2], path[n - 1]);
            let width = widths.get(n - 2).copied().unwrap_or(self.leg_width);
            let own = self.own(&path[..n - 1], widths);
            let poor = |end: Point| self.poor(&own, end, width);
            let end = if poor(to) {
                furthest(from, to, |p| !poor(p))
            } else {
                to
            };
            if distance(from, end) <= self.micro.0 as f64 || own.iter().any(|s| s.contains(end)) {
                path.pop();
                widths.truncate(n - 2);
                continue;
            }
            path[n - 1] = end;
            return;
        }
    }

    /// The copper of the leg so far and of `path`, a segment each, and the route's
    /// earlier copper on this Layer.
    fn own(&self, path: &[Point], widths: &[Nm]) -> Vec<Shape> {
        let leg = self
            .leg
            .windows(2)
            .map(|w| Shape::chain(w, self.leg_width.0 / 2));
        let path = path.windows(2).enumerate().map(|(i, w)| {
            let width = widths.get(i).copied().unwrap_or(self.leg_width);
            Shape::chain(w, width.0 / 2)
        });
        leg.chain(path)
            .chain(self.earlier.iter().cloned())
            .collect()
    }

    /// Whether a Track of `width` ending at `end` would be a poor connection, beside the
    /// route's `own` copper.
    fn poor(&self, own: &[Shape], end: Point, width: Nm) -> bool {
        poor_end(
            self.copper,
            (self.layer, self.net),
            &self.hidden,
            own,
            end,
            width,
        )
    }
}

/// Whether a Track of `width` and `(layer, net)` ending at `end` would be a poor
/// connection, as the `poor_connection` check sees one: its centre on no copper, its cap
/// touching copper of its Net. `own` is copper of the Net not on the board yet (the
/// route's, a pushed line's), and the board's Tracks in `hidden` are left out, as that
/// copper replaces them.
pub(super) fn poor_end(
    copper: &Copper,
    (layer, net): (Uuid, Option<Uuid>),
    hidden: &[Uuid],
    own: &[Shape],
    end: Point,
    width: Nm,
) -> bool {
    let shown =
        |i: &Item| !matches!(i, Item::Track { uuid } | Item::Via { uuid } if hidden.contains(uuid));
    let on = own.iter().any(|s| s.contains(end))
        || (copper.items_at(layer, end))
            .iter()
            .any(|i| !i.is_artwork() && shown(i));
    if on {
        return false;
    }
    let cap = Shape::disc(end, width);
    own.iter().any(|s| s.touches(&cap))
        || (copper.items_touching(layer, &cap)).into_iter().any(|i| {
            shown(&i)
                && !matches!(i, Item::Zone { .. } | Item::PlatedEdge { .. })
                && copper.net(i) == net
        })
}
