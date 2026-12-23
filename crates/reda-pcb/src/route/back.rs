//! Loop removal through the route's own Vias:
//! a leg that comes back onto
//! copper the route laid on its Layer before one of its Vias takes the loop out, the Vias
//! on it with it, as v0.1 loop removal takes a path through Vias
//! (`remove_loops_through_vias`). In-route loop
//! removal on one Layer's line is `smoothing::unloop`; this is the same, across the
//! route's Layer changes.

use reda_model::Uuid;
use reda_model::geom::{Nm, Point};
use schemars::JsonSchema;
use serde::Serialize;

use super::{Piece, Step};

/// Where the route comes back onto a leg it laid before one of its Vias: the route's
/// steps go back to that leg, cut where the route came back, and the route goes on from
/// there. What came after it (its Vias, the legs on other Layers, the current leg) goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Back {
    /// The index in the route's steps of the leg the route comes back onto. It and every
    /// step after it go.
    pub step: usize,
    /// That leg's points that stay: up to the last before where the route came back (that
    /// point itself when it came back at a corner). They become the current leg, and the
    /// click's `place` runs on from the last of them (or from the last that smoothing
    /// `kept`), through where the route came back.
    pub leg: Vec<Point>,
    /// The placed copper the loop takes out, for the red preview: the rest of that leg,
    /// every leg after it and the current leg's placed copper up to where the route came
    /// back. Its Vias go too; they are not Track pieces, so the Tool draws them from
    /// `step`.
    #[serde(skip)]
    #[schemars(skip)]
    pub removed: Vec<Piece>,
}

/// What [`find`] found: the [`Back`], and the segment of the current line it came back
/// on.
pub(super) struct Found {
    pub back: Back,
    /// The segment of the current line (from point `segment` to the next) that comes back.
    pub segment: usize,
    /// The point it comes back at.
    pub at: Point,
    /// The first point of the leg it comes back onto past `at`.
    pub next: usize,
}

/// Where `line`, the current leg on `layer` as it would be placed (its earlier points and
/// the path ahead), first comes back onto a leg in `steps` on `layer` that the route
/// left `layer` after (through its Vias, to copper on another Layer): going along `line`, the first contact (a corner, a point partway
/// along a segment, or a crossing, within [`ROUNDING`](super::ROUNDING)). A piece that
/// is not part of a segment the route had is taken only where `clear` says it keeps the
/// rules, at `width(segment)` for the line's and the leg's own width for the leg's.
pub(super) fn find(
    steps: &[Step],
    layer: Uuid,
    line: &[Point],
    width: &impl Fn(usize) -> Nm,
    clear: &impl Fn(Point, Point, Nm) -> bool,
) -> Option<Found> {
    // The legs on this Layer that the route left it after, through a Via and on another
    // Layer's copper. A Via the route stays on its Layer at joins two legs there and is
    // no loop.
    let legs: Vec<(usize, &super::Leg)> = (steps.iter().enumerate())
        .filter_map(|(i, s)| match s {
            Step::Leg(l) if l.layer == layer && l.points.len() > 1 => Some((i, l)),
            _ => None,
        })
        .filter(|&(i, _)| {
            (steps[i + 1..].iter())
                .any(|s| matches!(s, Step::Leg(l) if l.layer != layer && l.points.len() > 1))
        })
        .collect();
    if legs.is_empty() {
        return None;
    }
    for (j, w) in line.windows(2).enumerate() {
        let (c, d) = (w[0], w[1]);
        if c == d {
            continue;
        }
        let mut best: Option<(f64, usize, usize, Point)> = None;
        for &(s, leg) in &legs {
            for (i, seg) in leg.points.windows(2).enumerate() {
                if let Some((t, x)) = super::smoothing::contact(seg[0], seg[1], c, d)
                    && best.is_none_or(|(u, ..)| t < u)
                {
                    best = Some((t, s, i, x));
                }
            }
        }
        let Some((_, s, i, x)) = best else {
            continue;
        };
        let Step::Leg(leg) = &steps[s] else {
            unreachable!("a leg");
        };
        let (a, b) = (leg.points[i], leg.points[i + 1]);
        if (!super::smoothing::on_segment(x, a, b) && !clear(a, x, leg.width))
            || (!super::smoothing::on_segment(x, c, d) && !clear(x, d, width(j)))
        {
            continue;
        }
        // Back at the segment's far end is back at the leg's next corner.
        let i = if x == b { i + 1 } else { i };
        return Some(Found {
            back: Back {
                step: s,
                leg: leg.points[..=i].to_vec(),
                removed: Vec::new(),
            },
            segment: j,
            at: x,
            next: i + 1,
        });
    }
    None
}

/// The placed copper `found` takes out, for the red preview of what loop removal
/// deletes: the leg it comes back onto from where it does, every leg after it, and the
/// current leg's placed points `placed` (at `width`) up to where it came back. The Vias go
/// too; they are not Track pieces, so the Tool draws them from [`Back::step`].
pub(super) fn removed(
    steps: &[Step],
    found: &Found,
    line: &[Point],
    placed: &[Point],
    width: Nm,
    layer: Uuid,
    net: Option<Uuid>,
) -> Vec<Piece> {
    let piece = |layer, width, from, to| Piece {
        layer,
        net,
        width,
        from,
        to,
        sweep: reda_model::geom::Millideg(0),
    };
    let mut out = Vec::new();
    for (s, step) in steps.iter().enumerate().skip(found.back.step) {
        let Step::Leg(leg) = step else {
            continue;
        };
        let points: Vec<Point> = if s == found.back.step {
            std::iter::once(found.at)
                .chain(leg.points[found.next..].iter().copied())
                .collect()
        } else {
            leg.points.clone()
        };
        for w in points.windows(2).filter(|w| w[0] != w[1]) {
            out.push(piece(leg.layer, leg.width, w[0], w[1]));
        }
    }
    // The current leg's placed copper, up to where the line came back.
    let mut gone: Vec<(Point, Point)> = line[..=found.segment]
        .windows(2)
        .map(|w| (w[0], w[1]))
        .collect();
    gone.push((line[found.segment], found.at));
    for (a, b) in gone.into_iter().filter(|(a, b)| a != b) {
        if placed.windows(2).any(|w| {
            super::smoothing::on_segment(a, w[0], w[1])
                && super::smoothing::on_segment(b, w[0], w[1])
        }) {
            out.push(piece(layer, width, a, b));
        }
    }
    out
}
